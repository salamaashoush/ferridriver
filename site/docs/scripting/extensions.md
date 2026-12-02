---
title: Extensions
description: Author JavaScript and TypeScript extensions that register MCP tools, BDD steps, test fixtures, and configuration defaults across Ferridriver hosts.
---

# Extensions

An **extension** is a JavaScript or TypeScript module (or ESM package) that registers runtime capabilities across one or more Ferridriver hosts:

- **MCP server** (`ferridriver mcp`) — registers tools via `defineTool(...)`.
- **BDD test runner** (`ferridriver bdd`) — registers Cucumber step definitions, hooks, and parameter types via `Given`, `When`, `Then`, `Before`, `After`, `defineParameterType`, `setWorldConstructor`, and `setDefaultTimeout`.
- **Test runner** (`ferridriver test`) — contributes fixtures onto the base `test` chain with `defineFixtures(...)` so specs receive them without extra imports.
- **Standalone & session scripts** (`ferridriver run`, MCP `run_script`) — shares the same QuickJS VM and `tools.*` namespace.

Every host also honors `defineDefaults(...)`, letting a package ship default configuration so every suite does not need to copy the same settings. The same extension file can target all four hosts by branching on `ferridriver.host`, or narrow entries per host in `package.json`.

## Mental model

Registration helpers (`defineTool`, `Given`, `Before`, `defineFixtures`, `defineDefaults`) are **native Rust functions**, not JavaScript shims. Calling them at module top level records entries into a Rust-owned registry that hosts query and invoke directly.

Because registration happens as a top-level side effect when the module loads, there is no `activate()` or `onLoad()` lifecycle hook — your ES module's top-level body *is* the load hook.

## Detecting the host

`ferridriver.host` is set once per session to `"mcp"`, `"bdd"`, `"test"`, or `"script"`. Gate registrations on it so a multi-purpose extension only registers what the active host consumes:

```ts title="extensions/acme-auth.ts"
import { defineTool } from 'ferridriver';
import { Given } from '@cucumber/cucumber';

if (ferridriver.host === 'mcp') {
  defineTool({
    name: 'acme.login',
    description: 'Log a test user in and return the session cookie',
    inputSchema: {
      type: 'object',
      properties: { user: { type: 'string' } },
      required: ['user'],
    },
    allow: { net: ['*.acme.com'] },
    handler: async ({ args, request }) => {
      const res = await request.post('https://api.acme.com/login', {
        data: { user: args.user },
      });
      return { cookie: (await res.json()).cookie };
    },
  });
}

if (ferridriver.host === 'bdd') {
  Given('I am logged in as {string}', async function (user: string) {
    await this.page.goto(`https://app.acme.com/login?u=${user}`);
  });
}
```

Registering for a different host is harmless (hosts ignore contribution kinds they do not use), but gating keeps startup fast and intent explicit.

## Registering tools (`defineTool`)

Import `defineTool` from `'ferridriver'` and pass either an inline handler inside the manifest or a manifest paired with a separate handler function:

```ts title="extensions/register-tool.ts"
import { defineTool } from 'ferridriver';

// Inline handler on the manifest object
defineTool({
  name: 'vendor.area.action',   // required, globally unique
  title: 'Run vendor action',   // optional human label for tools/list
  description: '...',           // optional, surfaced in tools/list
  inputSchema: { /* ... */ },   // optional JSON Schema; enforced before handler runs
  outputSchema: { /* ... */ },  // optional JSON Schema; enforced on return value
  annotations: {                // optional MCP tool annotation hints
    readOnlyHint: true,
  },
  exposeAsTool: true,           // optional, default false (alias: exposeAsMcpTool)
  timeoutMs: 30000,             // optional per-invocation timeout
  allow: { /* ... */ },         // optional capability manifest
  handler: async (ctx) => { /* ... */ },
});

// Or manifest + separate handler
defineTool(manifest, async (ctx) => { /* ... */ });
```

`defineTool(...)` is the canonical TypeScript export; `tool(...)` and `ferridriver.tool(...)` remain available as runtime aliases.

### Manifest fields

| Field | Wire name | Default | Description |
|-------|-----------|---------|-------------|
| Name | `name` | required | Non-empty, globally unique key across all loaded extensions. |
| Title | `title` | — | Human-readable label surfaced in MCP `tools/list`. |
| Description | `description` | — | Surfaced in MCP `tools/list`. |
| Input schema | `inputSchema` | — | JSON Schema validated before the handler runs; non-conforming calls are rejected. |
| Output schema | `outputSchema` | — | JSON Schema validated against the return value and shipped as MCP `structuredContent`. |
| Annotations | `annotations` | — | Optional MCP tool hints (`title`, `readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`). |
| Capabilities | `allow` | `{}` | Declarative capability manifest (`commands` / `exec`, `net`). See [Capabilities](/scripting/capabilities). |
| Expose to MCP | `exposeAsTool` | `false` | Promote to a first-class MCP tool in `tools/list` (alias: `exposeAsMcpTool`). |
| Timeout | `timeoutMs` | — | Per-invocation handler timeout in milliseconds, enforced for every caller (fires `ctx.signal`). |

### `exposeAsTool` and namespaces

- **`false` (default):** callable from other extensions and scripts via `await tools.vendor.area.action(args)`, without advertising the tool in MCP `tools/list`. Ideal for shared helpers.
- **`true`:** promoted to a first-class MCP tool using `name`, `title`, `description`, `inputSchema`, `outputSchema`, and `annotations` as its wire contract. Both MCP calls and script calls invoke the same handler (`exposeAsMcpTool` is accepted as an alias).

Dotted names automatically project onto namespaces: a tool named `acme.login` can be called as `tools.acme.login(args)` or `acme.login(args)`.

### Handler context

| Field | Type | Notes |
|-------|------|-------|
| `args` | `Args` | Caller argument object (for promoted MCP tools, the JSON `arguments` object). |
| `page` | `Page` | Live browser page for the session. |
| `context` | `BrowserContext` | Live `BrowserContext` for the session. |
| `browser` | `Browser` | Root browser handle for multi-page operations. |
| `request` | `APIRequestContext` | Runner HTTP client; attenuated by `allow.net` when non-empty. |
| `fetch` | `typeof globalThis.fetch` | WHATWG `fetch`; shares the HTTP core and `allow.net` attenuation with `ctx.request`. |
| `commands` | `Commands` | Sandboxed command runner for declared `allow.commands`: `run`, `exec`, `start`, `open`, `write`, `read`, `wait`, `waitForOutput`, `status`, `stop`. |
| `vars` | `Vars` | Durable session-scoped string store (`get`, `set`, `has`, `delete`, `keys`). |
| `fs` | `Fs` | Filesystem API (`node:fs`), governed by realm-wide `[scripting.permissions]`. |
| `artifacts` | `Artifacts` | Output directory helper anchored at `artifactsRoot` (`root`, `write`, `writeBytes`, `read`, `readBytes`, `list`, `readdir`, `exists`, `remove`). |
| `sidecars` | `Sidecars` | `sidecars.connect(name)` for long-lived helpers declared in `[[sidecars]]`. |
| `settings` | `Settings` | Validated extension settings from `[extensions.settings.<namespace>]` in `ferridriver.toml`. |
| `session` | `SessionRef \| undefined` | Active session metadata when running inside a session-backed host. |
| `log` | `Log` | Structured diagnostics routed through the host's tracing subscriber (`log(msg, fields?)`, `.error`, `.warn`, `.info`, `.debug`, `.trace`, `.enabled(level)`). |
| `signal` | `AbortSignal` | Aborts when the tool's `timeoutMs` expires; forward to `fetch` or listeners for cooperative cancellation. |

Return any JSON-serializable value as the tool result. When `inputSchema` is declared, arguments are validated with full JSON Schema before entering the handler; when `outputSchema` is declared, the return value is validated symmetrically before returning to the caller.

## Contributing test fixtures (`defineFixtures`)

`defineFixtures` appends fixtures to the base `test` chain so specs receive them through `@ferridriver/test` without importing your package directly:

```ts title="packages/acme-fixtures/src/fixtures.ts"
defineFixtures<{ deployment: string }>({
  deployment: async ({}, use) => {
    await use("staging");
  },
});
```

```ts title="tests/deployment.spec.ts"
import { test, expect } from "@ferridriver/test";

test("knows where it is pointed", async ({ deployment }) => {
  expect(deployment).toBe("staging");
});
```

Entries follow `test.extend` override semantics in extension load order. The base chain seals once all extensions load, so calling `defineFixtures` inside a spec file, step file, or script throws and points you to `test.extend()`.

## Contributing config defaults (`defineDefaults`)

`defineDefaults` supplies baseline configuration defaults so adopting teams do not have to repeat boilerplate in every `ferridriver.toml`:

```ts title="packages/acme-defaults/src/defaults.ts"
defineDefaults({
  test: {
    timeout: 60_000,
    browser: { use: { testIdAttribute: "data-qa" } },
  },
});
```

Defaults sit at the **lowest** precedence layer — every `ferridriver.toml` file, `FERRIDRIVER_*` environment variable, and CLI flag overrides them. `ferridriver config` attributes values back to the package that supplied them. Calling `defineDefaults` from a spec, step file, or script throws.

:::warning Operator policy & forbidden default keys
Operators can enforce ceilings in `[extensions.policy]`:

- Set `fixtures = false` to refuse `defineFixtures` contributions (a package's own `test.extend` / `mergeTests` chains and `expect.extend` matchers remain unaffected).
- Set `configDefaults = false` to refuse `defineDefaults` contributions.
- `defineDefaults` may never set `extensions`, `bundler`, `scripting`, or `[test].moduleAliases`, because those control discovery, compilation, and trust boundaries. Unknown schema keys are also rejected by name.
:::

## Discovery and configuration

Configure extensions in `ferridriver.toml`:

```toml title="ferridriver.toml"
# ESM packages, package subpaths, files, or directories.
# Loaded by the MCP server, test runner, and BDD runner alike.
extensions = [
  "@acme/ferridriver-auth",
  "@acme/ferridriver-auth/login",
  "./extensions",
  "./tools/acme-login.ts",
]

[scripting]
# Sandbox env allow-list (default: [] -> process.env is {})
allowEnv = ["HOME", "TZ"]

[test]
# JS/TS BDD step-definition globs (defaults to steps/ and step_definitions/)
steps = ["features/steps/**/*.ts"]
```

`ferridriver bdd` bundles discovered step files together with configured `extensions` into one module, making an extension's `Given` / `When` / `Then` steps immediately available alongside local step files.

### Package manifest (`package.json`)

Packages with multiple entry points or host-specific modules can declare a `"ferridriver"` block in `package.json`:

```json title="package.json"
{
  "ferridriver": {
    "entries": [
      "./src/fixtures.ts",
      { "path": "./src/mcp-tools.ts", "hosts": ["mcp"] }
    ]
  }
}
```

Each entry is either a path string or an object narrowing `hosts` (`mcp`, `bdd`, `test`, `script`) and optional `requires`. Entry-level `requires` are checked only on matching hosts, so an MCP-only requirement does not block `ferridriver test`.

Without a `"ferridriver"` field, standard ESM resolution applies in order: `exports` (`import` / `default`), `module`, ESM `main`, and fallback `index.mjs` / `index.mts` / `index.ts` / `index.js` (with `"type": "module"`). CommonJS entries are intentionally rejected.

## Runtime guarantees

1. **Enforced `inputSchema`.** Non-conforming arguments are rejected before entering your handler, and invalid schemas are reported explicitly.
2. **Unique, non-empty tool names.** Duplicate, blank, or built-in-colliding names fail cleanly at load time. Always namespace names (`vendor.area.action`).
3. **Structured tool errors.** Throwing inside a tool handler reports a tool error with the message first and full detail after (unlike `run_script`, which returns a JSON payload with `status: "error"`).
4. **Universal `timeoutMs`.** Per-tool timeouts apply whether invoked through MCP or by another extension.
5. **Uniform recursive discovery.** All hosts share the same package resolver and accept `.js`, `.cjs`, `.mjs`, `.jsx`, `.ts`, `.cts`, `.mts`, and `.tsx` source files.

:::tip Hot-reload extensions without restarting MCP
After editing an extension file on disk, call `ferridriver_extensions` with `{ "action": "reload" }`. The server re-bundles all configured extensions in place, notifies the client if the tool list changed, and preserves open browser sessions, cookies, and `vars`.
:::

## Intentionally omitted features

- **`activate()` / `onLoad()` hooks:** ES module top-level evaluation already serves as your initialization hook.
- **Custom load ordering:** Files sort deterministically by path; cross-file ordering is not configurable.
- **Implicit cross-plugin state bus:** Share helpers via standard ES `import` statements (Oxc / `ferrijs-bundle` deduplicates shared modules).
- **Ordered middleware pipeline:** Not shipped; use [Capabilities](/scripting/capabilities) for policy enforcement.

## Next

- [Capabilities](/scripting/capabilities) — `allow.commands` and `allow.net` manifests
- [Sandbox & Runtime APIs](/scripting/sandbox) — globals, Node builtins, and permission limits
- [BDD JS / TS API](/bdd/javascript-api) — Cucumber-compatible `Given` / `When` / `Then` reference
