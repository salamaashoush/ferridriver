---
title: FAQ
description: Frequently asked questions about Ferridriver stability, architecture, WebDriver and Playwright comparisons, Docker setup, remote Chrome, HAR recording, and contributing.
---

# FAQ

## Is Ferridriver production-ready?

Ferridriver is **pre-1.0** (`0.8.x`). The browser API mirrors Playwright closely and is exercised by an extensive cross-backend test suite, but minor versions may still introduce breaking changes until `1.0.0`. Check the [CHANGELOG](/changelog) before upgrading.

## Why "Ferridriver"?

*Ferris* (the Rust mascot) + *driver* (browser driver). One word, no hyphen.

## Why not call Playwright over NAPI or IPC?

Two reasons:

1. **No second runtime:** Playwright's core is TypeScript running inside Node.js. Driving it from Rust still requires shipping Node and crossing an IPC bridge. Ferridriver implements the browser protocols directly in Rust.
2. **Hot paths stay native:** Auto-wait polling, selector compilation, retry loops, and trace capture execute in Rust. Even when you use `@ferridriver/node` from Node.js or Bun, each action or assertion crosses the NAPI boundary once rather than once per poll tick.

## How does Ferridriver compare to `thirtyfour` or `fantoccini`?

`thirtyfour` and `fantoccini` are W3C WebDriver clients for Rust. Ferridriver speaks **CDP (pipe and WebSocket), WebDriver BiDi, Playwright WebKit Inspector, and W3C Classic WebDriver (`webdriver` backend)** behind a single Playwright-shaped API.

That gives you auto-waiting strict locators, network interception, trace archives, video recording, a parallel test runner, BDD, an MCP server, and real Safari (`safaridriver`) / ChromeDriver / Ladybird support over W3C WebDriver in one stack.

## Can I use Ferridriver from Python, Java, or Go?

Not directly. First-class APIs exist for **Rust** (`ferridriver`, `ferridriver-test`) and **TypeScript / JavaScript** (natively via `ferridriver test` / `@ferridriver/test`, and from Node/Bun via `@ferridriver/node`). Python, Java, and .NET bindings are not on the roadmap.

## How do I run tests across multiple browsers in parallel?

Define one entry per browser under `[[test.projects]]` (see [Configuration → Projects](/test-runner/config#projects-matrix-runs)). Independent projects run concurrently locally, and in CI you can fan out by `--project` and `--shard` and fold all shard `blob` reports back together with `ferridriver merge-reports`.

## Does Ferridriver work in Docker?

Yes. For **TypeScript / BDD / MCP** containers, install the prebuilt binary with `install.sh` — no Rust or Node toolchain required. For **compiling Rust test crates** inside Docker, use Rust `1.98+` (Ferridriver's MSRV is `1.98.0`):

```dockerfile title="Dockerfile"
FROM rust:1.98-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
    curl ca-certificates pkg-config libclang-dev \
    && rm -rf /var/lib/apt/lists/*

# Prebuilt CLI binary (fast, skips compiling ferridriver-cli)
RUN curl -fsSL https://raw.githubusercontent.com/salamaashoush/ferridriver/main/install.sh \
    | bash -s -- --no-browser
ENV PATH="/root/.ferridriver/bin:${PATH}"

# Install Chromium and required Linux shared libraries
RUN ferridriver install --with-deps chromium
```

## Can I connect to an existing Chrome window?

Yes. Launch Chrome with remote debugging enabled and connect over CDP WebSocket (`cdp-ws` / `backend = "cdp"` with `transport = "ws"`), or use `--auto-connect`:

```bash
# Start Chrome with remote debugging
google-chrome --remote-debugging-port=9222

# Connect from the CLI (mcp, test, bdd, or session)
ferridriver mcp --connect ws://127.0.0.1:9222/devtools/browser/...
```

Or connect programmatically in Rust or TypeScript:

```rust
use ferridriver::chromium;

let browser = chromium()
    .connect_over_cdp("http://127.0.0.1:9222", Default::default())
    .await?;
```

## How do I capture network traffic as a HAR file?

Pass `recordHar` when creating a `BrowserContext` (the archive flushes when the context closes):

```ts
const context = await browser.newContext({
  recordHar: { path: 'test-results/network.har', content: 'embed' },
});
```

In Rust, chain `.record_har(RecordHarOptions { ... })` on `browser.new_context()`. You can also record or replay HAR archives on a page or context with `routeFromHAR` / `route_from_har`.

- **`recordHar` recording** works on `cdp` (`pipe` and `ws`), `webkit`, `juggler`, and `bidi` (Classic `webdriver` has no network event stream).
- **`route`, `unroute`, and `routeFromHAR`** work on `cdp`, `webkit`, `juggler`, and `bidi` (Classic `webdriver` does not expose network interception).

## Does the MCP server work with Claude Code?

Yes:

```bash
claude mcp add ferridriver -- ferridriver mcp
```

See [MCP setup](/mcp/setup) for Claude Desktop, Cursor, Windsurf, and HTTP transport configuration.

## Can I mix Rust and JavaScript/TypeScript BDD steps in one suite?

Yes. Rust `#[given]` / `#[when]` / `#[then]` steps (including the 163 built-in steps) and JS / TS step files register into a single unified registry. A `.feature` file can freely mix steps implemented in either language.

## Is the API stable across minor versions?

Not yet. Minor `0.x` releases may contain breaking changes documented in the [CHANGELOG](/changelog). Semver stability begins at `1.0.0`.

## Where do I report bugs?

Open an issue at [github.com/salamaashoush/ferridriver/issues](https://github.com/salamaashoush/ferridriver/issues) and include:

- `ferridriver --version`
- `rustc --version` (for Rust suites)
- OS and CPU architecture
- Output of `ferridriver -vv ...` reproducing the failure
- A minimal repro (a single `.spec.ts`, `.feature`, or short Rust test)

## How do I contribute?

See [Contributing](/contributing). Pull requests are welcome — open an issue or draft PR describing the change before investing in a large patch.
