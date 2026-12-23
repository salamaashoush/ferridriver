---
title: MCP Server
description: Scripting-focused MCP server for browser automation with 13 tools, sandboxed run_script execution, WebMCP support, and isolated multi-session contexts.
---

# MCP Server

Ferridriver ships a scripting-focused MCP server for browser automation with **thirteen tools**. It works with any MCP client, including Claude Code, Cursor, Claude Desktop, Windsurf, and remote HTTP clients.

- **Session & navigation (3):** `connect`, `navigate`, `page`
- **Observation (4):** `snapshot`, `screenshot`, `evaluate`, `search_page`
- **Diagnostics (1):** `diagnostics`
- **Scripting (1):** `run_script`
- **BDD (1):** `run_bdd`
- **WebMCP (2):** `webmcp_tools`, `webmcp_call`
- **Introspection (1):** `ferridriver_extensions`

## Why thirteen tools?

Most browser MCP servers expose 58 to 69 granular action tools (`click`, `fill`, `hover`, `press_key`, `select_option`, and so on). Loading dozens of JSON schemas consumes thousands of context tokens on every turn, and chaining individual tool calls forces an LLM round-trip for every button click or form field.

Ferridriver flips that model so agents drive the server like a JavaScript runtime:

- **Observe** with `snapshot` (compact accessibility tree), `search_page`, or `screenshot` (visual fallback when layout or canvas matters).
- **Act** with `run_script` — one tool call executes sandboxed JavaScript or TypeScript against live `page`, `context`, `request`, and `browser` bindings. A single turn can navigate, fill a multi-field form, assert state, and call an API without intermediate round-trips.
- **Delegate to the page** with `webmcp_tools` and `webmcp_call` when a site exposes structured [WebMCP](/scripting/webmcp) tools directly.
- **Verify** with another `snapshot`, `evaluate`, or `diagnostics` call.

:::tip Grounding agents automatically
You can point AI agents at `/ferridriver/llms.txt` (compact documentation index) or `/ferridriver/llms-full.txt` (full reference corpus) so they load Ferridriver's scripting, locator, and test APIs without guesswork.
:::

## Running the server

```bash title="terminal"
# stdio (Claude Code, Cursor, Claude Desktop, Windsurf)
ferridriver mcp

# HTTP on port 8080
ferridriver mcp --transport http --port 8080

# Backend choice
ferridriver mcp --backend webkit          # Playwright WebKit
ferridriver mcp --backend juggler         # Playwright's Firefox
ferridriver mcp --backend bidi            # stock Firefox via WebDriver BiDi
ferridriver mcp --backend cdp --headless
ferridriver mcp --backend cdp --cdp-transport ws --headless

# Attach to a running Chrome
ferridriver mcp --auto-connect chrome
ferridriver mcp --connect ws://localhost:9222/devtools/browser/...
```

## Isolated sessions

Every browser tool accepts an optional `session` parameter (default: `"default"`). Sessions use the format `instance:context`, where `instance` selects the browser process (flags, proxy, DNS, profile) and `context` selects an isolated `BrowserContext` inside it with its own cookies, storage, and network state.

```text title="sessions"
session: "admin"          isolated context "admin" on the default browser instance
session: "staging:qa"     context "qa" on browser instance "staging"
```

:::info Bare names are contexts
A `session` value without a colon (`"staging"`) selects a context named `"staging"` on the `"default"` instance, not a separate browser instance. Always pass `"instance:context"` (such as `"staging:admin"`) when targeting a configured environment instance.
:::

## Extensions

JavaScript and TypeScript extension files can register additional MCP tools via `defineTool(...)` (the canonical TypeScript export; `tool(...)` is its runtime alias) and BDD steps via `Given` / `When` / `Then`. They run on the same QuickJS engine as `run_script`, enforce JSON Schema input validation and declared capabilities, and can be hot-reloaded from disk via `ferridriver_extensions`.

See [Extensions](/scripting/extensions) for the authoring contract and [Capabilities](/scripting/capabilities) for `allow.commands` and `allow.net`.

## Next

- [Client Setup](/mcp/setup) — configure Claude Code, Cursor, Claude Desktop, Windsurf, or remote HTTP clients
- [Tools Reference](/mcp/tools) — parameters and behavior for all 13 built-in tools
- [`run_script` Reference](/scripting/run-script) — globals, return payloads, and examples
