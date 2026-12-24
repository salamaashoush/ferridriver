# ferridriver-mcp

[![crates.io](https://img.shields.io/crates/v/ferridriver-mcp.svg?logo=rust&color=c97b4a)](https://crates.io/crates/ferridriver-mcp)
[![docs.rs](https://img.shields.io/docsrs/ferridriver-mcp?logo=docs.rs&color=c97b4a)](https://docs.rs/ferridriver-mcp)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-c97b4a.svg)](https://github.com/salamaashoush/ferridriver)

MCP (`2025-11-25` / `2026-07-28`) server library for ferridriver. Implements a
lean **14-tool Code-Mode** surface where `run_script` (persistent per-session
QuickJS JS/TS VM with built-in `ferrimock`) is the primary action path, paired
with cheap read-only observation tools and progressive-discovery MCP Resources.

This crate is the **library** behind `ferridriver mcp`. The binary that ships
it is `ferridriver-cli`. Depend on `ferridriver-mcp` directly only when
embedding the server in another Rust process.

## Tools (14)

| Tool | Category | `readOnly` | Purpose |
|---|---|---:|---|
| `connect` | Bootstrap | `false` | Launch or attach to a browser (`cdp-pipe`, `cdp-ws`, `bidi`, `webkit`) |
| `navigate` | Bootstrap | `false` | Navigate to a URL (with `NavigationPolicy` & bounded accessibility snapshot) |
| `page` | Bootstrap | `false` | Tab, context, and browser lifecycle (`list`, `select`, `new`, `close`, `back`, `forward`, `reload`, `close_context`, `close_instance`, `close_browser`) |
| `snapshot` | Observation | `true` | ARIA tree (`[ref=eN]`), Markdown, or `format: "structured"` extraction with `track` diffs and hidden-text stripping |
| `screenshot` | Observation | `true` | PNG / JPEG / WebP image capture + `artifact://` `ResourceLink` |
| `search_page` | Observation | `true` | Fast literal/regex grep over page content without pulling a full snapshot |
| `evaluate` | Observation | `false` | Lightweight in-page DOM/window JS expression |
| `inspect` | Inspection | `true` | Pure read-only inspection (`console`, `console_detail`, `network`, `network_detail`, `capture_api`, `trace_insight`, `trace_inspect`) |
| `audit` | Profiling | `false` | Active profiling & audits (`audit`, `accessibility`, `page_quality`, `trace_start`, `trace_stop`, `heap_*`, `coverage_*`) |
| `run_script` | Action | `false` | Persistent QuickJS JS/TS runtime (`page`, `context`, `browser`, `request`, `ferrimock`, `secrets`, `artifacts`, `vars`, `args`, `tools.*`) |
| `run_bdd` | Testing | `false` | Execute Gherkin features/scenarios on the live session |
| `ferridriver_extensions` | Extensions | `false` | List and hot-reload custom JS/TS extensions (`tools/list_changed`) |
| `webmcp_tools` | WebMCP | `true` | Discover page-registered WebMCP & DevTools 3P tools |
| `webmcp_call` | WebMCP | `false` | Invoke a page-registered tool (with `ActionGate` & HMAC confirmation gate) |

All tools accept `session` (`"<instance>:<context>"`, default `"default"`).

## Progressive-Discovery Resources

Zero upfront schema cost; agents read on demand via `resources/read`:

- `ferridriver://docs/scripting` — complete `run_script` globals, inline ESM/TS & `artifacts` guide
- `ferridriver://docs/ferrimock` — in-process `ferrimock` DSL (`http`, `graphql`, `mcp`, `ai`, `ws`, `fake`) & `context.routeMock` / `page.routeMock`
- `ferridriver://docs/bdd-steps` — built-in Gherkin step reference
- `browser://session/{session}/{kind}` — live `page-info`, `snapshot`, `screenshot`, `console`, `network`, `cookies`
- `artifact://{path}` — screenshots, traces, audits, and script artifacts

## Transports & Security

- **stdio** (default) — Claude Desktop, Cursor, Claude Code.
- **Streamable HTTP** (`/mcp`) — enforces `Origin` validation (`403` on cross-origin browser tabs), `Host` allowlisting, optional multi-tenant `Authorization: Bearer` tokens (constant-time SHA-256 verification), `4 MiB` body cap, JSON-RPC `-32700`/`-32600` validation, and `CancellationToken` graceful shutdown.

## Embedding

```rust
use ferridriver_mcp::mcp::{HttpOptions, serve_http, serve_stdio};
use ferridriver::backend::BackendKind;
use ferridriver::state::ConnectMode;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // stdio transport (mode, backend, headless)
    serve_stdio(ConnectMode::Launch, BackendKind::CdpPipe, /* headless */ true).await?;

    // or Streamable HTTP on loopback 127.0.0.1:<port>/mcp
    serve_http(ConnectMode::Launch, BackendKind::CdpPipe, HttpOptions { port: 8080, ..Default::default() }, /* headless */ true).await?;
    Ok(())
}
```

To customize the server (config, extensions, bearer tenants, `allowed_origins`,
`allowed_hosts`, or a pre-bound `TcpListener`), use `serve_http_with`,
`serve_http_clients`, or `serve_http_on_listener`.

## License

MIT OR Apache-2.0
