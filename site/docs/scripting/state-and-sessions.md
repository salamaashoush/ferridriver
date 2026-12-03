---
title: State and Sessions
description: Session isolation, globalThis versus durable vars persistence, browser handle freshness, and BDD per-scenario World lifecycles.
---

# State and Sessions

Understand what persists between script and tool calls under the MCP server, named CLI sessions, and the BDD / test runners.

## Sessions

Every MCP call targets a **session** identified by `session` (`instance:context`, default `"default"`). All `run_script` and extension tool calls sharing the same session key share browser state and script state.

```text title="sessions"
session: "admin"          isolated context "admin" on the default browser instance
session: "staging:qa"     context "qa" on browser instance "staging"
session: "default"        implicit default ("default:default")
```

- **Instance** (before `:`): selects the browser process with its own launch flags, proxy, DNS rules, and profile.
- **Context** (after `:`): isolates cookies, localStorage, and network state inside that browser.

Different sessions never share state and run independently in parallel. Calls targeting the same session are serialized so two scripts never race on one tab.

## Two ways to keep state

### `globalThis` (fast working memory)

Assignments on `globalThis` (`globalThis.cache = ...`, top-level `var`, helper functions) stay visible to later calls in the same session. Use `globalThis` for rich in-memory state such as parsed objects, helper closures, or accumulated data.

### `vars` (durable string store)

`vars` is a session-scoped `string -> string` store (`vars.set`, `vars.get`, `vars.has`, `vars.delete`, `vars.keys`) backed in Rust outside QuickJS. Use it for small values that must survive a VM reset — captured auth tokens, pagination cursors, or workflow IDs.

```js title="state-example.js"
// First call: discover, cache in memory, persist critical values
const token = await page.evaluate(() => localStorage.token);
globalThis.parsed = parseSomethingExpensive();
vars.set("auth_token", token);
return "ready";

// Later call in the same session
const token = vars.get("auth_token");  // always present
const parsed = globalThis.parsed;      // present unless VM reset
```

## When `globalThis` resets (and `vars` survives)

`globalThis` is silently wiped to a clean VM on the next call if:

- A script hits its timeout or runs out of memory.
- The session's browser relaunches or reconnects (preventing dead references).
- Extensions are hot-reloaded via `ferridriver_extensions(action: "reload")`.
- The server reclaims an idle session's script VM under memory pressure.

`vars` survives every one of those events for the lifetime of the session, ending only when the session exceeds its idle timeout (default 30 minutes), is explicitly closed, or the server stops.

:::tip Rule of thumb
Build rich working structures freely in `globalThis`, and mirror the handful of strings you cannot afford to recompute into `vars`.
:::

## Never cache browser handles

`page`, `context`, `request`, and `browser` are re-bound on every call to always reflect the session's live browser. Cache values you *read* from them, never the handles themselves.

```js title="handle-freshness.js"
// Bad: handle goes stale if the browser relaunches or tabs change
globalThis.savedPage = page;

// Good: cache extracted data instead
globalThis.savedTitle = await page.title();
```

## Shared `globalThis` within a session

:::warning Tools in one session share `globalThis`
Extension tools and `run_script` calls inside the same session share one `globalThis` working space — it is not an isolation boundary between tools. Never depend on undocumented globals from another tool, and never monkey-patch built-ins (`JSON`, `Array.prototype`, `fetch`), because mutations affect later calls in that session. Different sessions are completely isolated.
:::

## BDD: per-scenario World

Under `ferridriver bdd`, state isolation works differently from interactive MCP sessions. Each worker runs one QuickJS VM; scenarios run in parallel across workers and serially within each worker:

- The **World** (`this`) is rebuilt fresh for every scenario (`this.page`, `this.context`, and custom fields reset cleanly).
- `setWorldConstructor` and `setDefinitionFunctionWrapper` apply per worker VM (last registration wins).
- Use `this` (the World) for per-scenario state and `BeforeAll` / `AfterAll` hooks for run-level setup instead of `vars` or `globalThis`.

See [BDD JS / TS API](/bdd/javascript-api) for World and hook details.

## Sharing code via ES imports

Share helpers and in-memory caches across extensions with normal ES `import` statements rather than relying on `globalThis`. The Oxc (`ferrijs-bundle`) module-graph compiler deduplicates imported modules so every extension sees the same module instance:

```ts title="shared/state.ts"
export const cache = new Map<string, unknown>();
```

```ts title="extensions/reader-writer.ts"
import { cache } from './shared/state.js';
import { defineTool } from 'ferridriver';

defineTool({ name: 'a.read', handler: () => cache.get('key') });
defineTool({ name: 'b.write', handler: ({ args }) => cache.set('key', args.value) });
```
