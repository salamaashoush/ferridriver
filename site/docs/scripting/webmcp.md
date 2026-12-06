---
title: WebMCP
description: Discover and invoke page-registered WebMCP tools from scripts, tests, Rust, and the MCP server across frames and browser backends.
---

# WebMCP

[WebMCP](https://github.com/webmachinelearning/webmcp) lets web pages expose structured tools directly to agents — either programmatically via `document.modelContext.registerTool()` or declaratively via `<form toolname>`. Each tool publishes a name, description, JSON input schema, and behavioral hints.

Ferridriver discovers and invokes WebMCP tools from scripts, the test runner, Node, Rust, and the MCP server through one consistent API: `page.webmcp` and `frame.webmcp`.

## Enabling WebMCP

WebMCP currently lives behind browser feature flags:

- **Chromium:** launch with `--enable-features=WebMCP`. Ferridriver automatically merges `WebMCPTesting` and `DevToolsWebMCPSupport` into Chromium's `--enable-features` switch alongside its own defaults, so passing `WebMCP` alone is enough.
- **Firefox:** enable the preferences `dom.modelcontext.enabled` and `dom.modelcontext.testing.enabled`.

```ts title="launch-webmcp.ts"
const browser = await chromium().launch({
  args: ["--enable-features=WebMCP"],
});
```

```toml title="ferridriver.toml"
# Enable WebMCP in the MCP server's browser
[mcp.browser]
chromeArgs = ["--enable-features=WebMCP"]
```

:::info Secure context required
WebMCP requires a secure context (`https:` or `http://localhost` / `http://127.0.0.1`). Calling `page.webmcp` on a document where WebMCP is unavailable rejects with `WebMCP discovery is unavailable in this document`.
:::

## Listing tools

```ts title="list-tools.ts"
const tools = await page.webmcp.tools();
// [{
//   name: "search_flights",
//   title: "Search flights",
//   description: "Find flights between two airports",
//   inputSchema: { type: "object", properties: { from: { type: "string" }, to: { type: "string" } } },
//   annotations: { readOnly: true },
//   origin: "https://example.com",
//   frame: { name: "", url: "https://example.com/" },
// }]
```

| Field | Meaning |
|-------|---------|
| `name`, `description` | Registered identifier and description. |
| `title` | Optional human-readable label supplied by the page. |
| `inputSchema` | JSON Schema for the tool input (auto-generated from fields for `<form toolname>` tools). |
| `annotations` | Optional hints: `readOnly`, `untrustedContent` (output may include third-party content), `consequential` (side effects such as payments), `debugging`, and `autosubmit` (for self-submitting forms). |
| `origin` | Origin of the document that registered the tool. |
| `declarative` | `true` for `<form toolname>` tools. |
| `frame` | Owning frame's name and URL at listing time. |

By default, `page.webmcp` inspects the main frame and `frame.webmcp` inspects that single frame. Pass `{ allFrames: true }` to discover tools across every descendant frame, including cross-origin iframes:

```ts title="all-frames.ts"
const everywhere = await page.webmcp.tools({ allFrames: true });
const checkout = page.frame("checkout");
if (!checkout) throw new Error("checkout frame not found");
await checkout.webmcp.tools();
```

## Calling a tool

```ts title="call-tool.ts"
const result = await page.webmcp.callTool("search_flights", {
  from: "CAI",
  to: "AMS",
});
```

The page runs the tool directly, so it may navigate, mutate state, or await user confirmation (a declarative form without `toolautosubmit` fills its inputs and waits for a real submit). Whatever the tool returns — including `{ isError: true }` — resolves as the call's return value.

`callTool` rejects when:

- No tool matches the requested name (the error lists available tools on the frame).
- The tool throws (carrying the tool's own message as `WebMCP tool "<name>" failed: ...` where the backend exposes it).
- The document navigates away, the frame detaches, or the page closes mid-call.
- The call exceeds `timeout` (defaults to the page timeout; `0` waits without limit).

When a call times out, Ferridriver cancels it in the page rather than abandoning it — aborting the `AbortSignal` passed as the tool's second argument:

```ts title="cancellable-tool.ts"
document.modelContext.registerTool({
  name: "export_report",
  description: "Builds a large report",
  execute: async (input, { signal }) => buildReport(input, { signal }),
});
```

With `{ allFrames: true }`, `callTool` locates the tool in any frame as long as the name is unique across frames; otherwise invoke it on the owning `frame.webmcp`.

## Waiting for registration

:::tip Avoid racing dynamic tool registration
Pages register script tools asynchronously, and `<form toolname>` tools register on a later task after DOM insertion. Wait for the tool explicitly before calling it.
:::

```ts title="wait-for-tool.ts"
await page.webmcp.waitForTool("subscribe", { timeout: 5000 });
await page.webmcp.callTool("subscribe", { email: "ada@example.com" });
```

`waitForTool` resolves with the tool descriptor once registered. On timeout, it clearly distinguishes between WebMCP being unavailable in the document versus the tool never registering in time.

## Using WebMCP from the MCP server

The MCP server exposes two dedicated tools (`webmcp_tools` and `webmcp_call`) and automatically appends a `### WebMCP tools` section to `navigate` and tab-switching `page` responses whenever the main frame registers tools.

- **`webmcp_tools`** lists tools across all frames with schemas, annotations, and owning frames.
- **`webmcp_call`** invokes a tool by `name` and `input`, with optional `frame` disambiguation, `timeout` cancellation, and `confirmation_token` approval for consequential actions.

### Consequential tool confirmation (`confirmConsequential`)

WebMCP tools that perform side effects (such as payments or destructive mutations) declare `annotations.consequential = true`. Enable `[mcp] confirmConsequential = true` (enabled automatically under `[mcp] sandbox = "strict"`) to require explicit two-step confirmation before `webmcp_call` executes them:

```toml title="ferridriver.toml"
[mcp]
confirmConsequential = true
```

1. The first `webmcp_call` without `confirmation_token` does not execute the page tool. Instead it returns a structured `confirmation_required` payload containing the tool name, origin, input payload, and a short-lived single-use HMAC-SHA256 `confirmationToken` bound to `(session, tool, canonical_input_hash, expiry)`.
2. After approval, re-call `webmcp_call` with the exact same `name`, `input`, and `confirmation_token`. The server verifies the HMAC binding, consumes the single-use token (rejecting replays or modified inputs), and executes the tool.

See [MCP Tools Reference](/mcp/tools#webmcp-2) for full parameter details.

## Backend support

| Backend | Listing | Calling | Cancellation |
|---------|---------|---------|--------------|
| `cdp` (`pipe` / `ws` transport; aliases `cdp-pipe`, `cdp-ws`) | Isolated world (immune to page overrides of `getTools`) | Via DevTools with the tool's own error message | Tool's `AbortSignal` aborts |
| `webdriver` / WebDriver BiDi to Chromium (ChromeDriver) | In page | In page (errors report `the invocation failed`) | Tool's `AbortSignal` aborts |
| `bidi` (Firefox) | In sandbox | In page | Not supported (Firefox does not pass an `AbortSignal`) |
| `webkit` | Unavailable | Unavailable | — |

Firefox currently supports tools only in the top-level window and does not register declarative `<form toolname>` tools.
