---
title: Comparison
description: Honest comparison of Ferridriver against Playwright, Puppeteer, Selenium, Cypress, and browser MCP servers, backed by reproducible benchmark numbers.
---

# Comparison

An honest comparison between Ferridriver and the four browser-automation frameworks you are most likely evaluating — plus the agent-facing MCP and CLI tools each ecosystem ships.

## At a glance

| Capability | **Ferridriver** | Playwright | Puppeteer | Selenium | Cypress |
|------------|-----------------|------------|-----------|----------|---------|
| **Primary engine** | Rust core (single static binary) | Node.js core (TS) | Node.js core (TS) | Per-language client | Browser-resident JS |
| **Language surfaces** | Rust (`ferridriver`, `ferridriver-test`), native TS/JS (`@ferridriver/test` via QuickJS — no Node), Node/Bun (`@ferridriver/node` via NAPI) | TypeScript/JS, Python, Java, .NET | TypeScript/JS | Java, Python, JS, .NET, Ruby, Go | TypeScript/JS |
| **Protocols** | CDP pipe, CDP WS, WebDriver BiDi, W3C Classic WebDriver, Playwright WebKit Inspector | CDP, Playwright WebKit Inspector, Playwright FF | CDP, WebDriver BiDi | W3C WebDriver, CDP | None (runs in-page) |
| **Browsers & mobile** | Chromium (`chrome-headless-shell` default), Firefox, WebKit (PW build), real Safari (`safaridriver`), Ladybird, Lightpanda, Android (ADB / Chrome / WebView), iOS Simulator | Chromium (`chrome-headless-shell`), Firefox, WebKit (PW build), Android | Chromium, Firefox | All major + vendor drivers | Chromium, Firefox, Edge |
| **Real Safari** | Yes (`safaridriver`) | No (Playwright WebKit) | No | Yes (`safaridriver`) | No |
| **Auto-wait & strict locators** | Yes (in Rust core) | Yes | Manual `waitForSelector` | Manual | Yes (auto-wait) |
| **Network mocking & HAR** | `route` / `unroute` / `routeFromHAR` replay & `recordHar` recording (CDP, WebKit, and BiDi; Classic `webdriver` has no network interception) | `route` / HAR replay & recording | `setRequestInterception` | Proxy / BiDi | `cy.intercept` |
| **Trace viewer & UI mode** | Playwright v8 trace ZIP, viewer & UI mode embedded in binary (offline) | Yes | No | BiDi traces | Runner UI |
| **Test framework** | Rust `ferridriver-test` (`#[ferritest]`) **and** native TS/JS `ferridriver test` (`@ferridriver/test`) | `@playwright/test` | BYO (Jest/Vitest) | BYO per language | Built-in |
| **BDD / Gherkin** | Bundled (`ferridriver-bdd`, 163 built-in steps) + native `playwright-bdd` & `@cucumber/cucumber` drop-in | Community plugins | Community plugins | Per-language Cucumber | Community plugins |
| **MCP server** | Bundled (13 tools, extensible via JS/TS extensions) | `@playwright/mcp` (69 tools) | `chrome-devtools-mcp` (58 tools, 3 in `--slim`) | No | No |
| **Parallelism** | In-process threads/tasks + per-worker QuickJS VMs | Per-process Node workers | Per-script | Selenium Grid | Per-spec |
| **CI artifacts** | Screenshots, video (MP4/WebM), trace ZIP, JUnit, HTML, blob merge, Allure, CTRF, Perfetto | Same core set | DIY | DIY | Screenshots, video |
| **API stability** | Pre-1.0 (`0.8.x`) | Stable | Stable | Stable | Stable |
| **License** | MIT OR Apache-2.0 | Apache-2.0 | Apache-2.0 | Apache-2.0 | MIT |

## When to pick each tool

### Pick Ferridriver when

- **Your team writes Rust** and wants E2E tests in Cargo with typed fixtures, no Node sidecar, and full rustdoc.
- **You want one static binary** that runs Playwright-compatible TypeScript specs, Gherkin BDD suites, named sessions, codegen, an MCP server, UI mode, and the trace viewer offline.
- **You want fast startup and dense parallelism** — each worker is an in-process thread and QuickJS VM rather than a full Node.js process.
- **You need real Safari (`safaridriver`), Android ADB/WebView, or iOS Simulator** alongside Chromium, Firefox, and WebKit.
- **You want an extensible agent browser** with built-in DevTools performance insights, V8 heap snapshot diffs, axe-core accessibility audits, Lighthouse SEO/best-practice checks, and hot-reloadable custom tools.

### Pick Playwright when

- **You need a stable 1.x API contract today** (Ferridriver is pre-1.0).
- **You need first-class Python, Java, or .NET SDKs.**
- **You want `@playwright/cli` + SKILLs markdown workflows** for coding agents rather than an MCP server or `ferridriver run --report`.

### Pick Puppeteer when

- **You only target Chromium** inside a Node.js project and want a minimal library without a test runner.

### Pick Selenium when

- **You operate a large multi-OS Selenium Grid** or standardize strictly on W3C WebDriver across many languages.

### Pick Cypress when

- **In-browser time-travel debugging** for single-tab, single-origin Chromium apps is your primary workflow.

## Honest current gaps

- **Pre-1.0 stability:** Minor releases (`0.8` → `0.9`) may still include breaking API changes until `1.0.0`.
- **Language bindings:** Rust and TypeScript/JavaScript (`@ferridriver/test`, `@ferridriver/node`) are first-class; Python, Java, and .NET SDKs are not planned.
- **Classic WebDriver & BiDi protocol limits:** `route`, `unroute`, `routeFromHAR`, and `recordHar` all work across CDP (`pipe` / `ws`), WebKit, and BiDi, while Classic `webdriver` does not expose network interception. On BiDi, `Download.cancel()`, engine tracing / `metrics()`, keyboard-modifier taps, background color override, and WebSocket frame observation return `Unsupported`. A Firefox that ferridriver connects to rather than launches also refuses `hasTouch`, `emulateMedia` other than `colorScheme`, and moving the mouse out of the window.
- **Playwright CLI skills bundle:** Ferridriver exposes coding agents through its 13-tool MCP server, named sessions (`ferridriver session`), and `ferridriver run --report`, rather than a separate `@playwright/cli`-style skills pack.

:::info Features that shipped since earlier releases
`recordHar` recording (CDP, WebKit, and BiDi), cross-platform Playwright WebKit (Linux, macOS, and Windows), interactive locator picking (`ferridriver codegen --pick-locator` and the embedded recorder app), and Chromium extension loading (`LaunchOptions.extensions` alongside `--load-extension` via launch `args` / persistent contexts) are all implemented and tested.
:::

## Agent tooling

| Capability | **Ferridriver MCP** | `@playwright/mcp` | `chrome-devtools-mcp` |
|------------|---------------------|-------------------|-----------------------|
| Tool count | 13 | 69 | 58 (3 in `--slim`) |
| Distribution | Single static binary | Node + `playwright` | Node + `puppeteer-core` |
| Arbitrary script execution | `run_script`, `evaluate` | `browser_evaluate`, `browser_run_code_unsafe` | `evaluate_script` |
| Performance insights | `diagnostics` (`trace_start` / `trace_stop`): 19 DevTools insights checked against DevTools | No | `performance_start_trace`, `performance_analyze_insight` |
| Accessibility audits | `page.checkAccessibility()` (axe-core) | No | Inside `lighthouse_audit` |
| SEO & best-practices audits | `page.checkPageQuality()` (10 Lighthouse audits) | No | Inside `lighthouse_audit` |
| Heap snapshots & diffs | `page.takeHeapSnapshot()` (dominators, retaining paths, diffs) | No | 13 tools |
| WebMCP support | `webmcp_tools`, `webmcp_call`, `page.webmcp` (Chromium & Firefox) | No | `list_webmcp_tools`, `execute_webmcp_tool` |
| Server extensibility | `defineTool` / `ferridriver ext` (custom tools, fixtures, sidecars) | No | No |
| Test generation | `run_bdd`, `codegen`, `ferridriver run --code` | Via `@playwright/cli` | No |

A smaller MCP tool surface reduces per-turn prompt token overhead because every tool schema sits in the model's context on every turn. Ferridriver keeps 13 focused tools and lets `run_script` execute multi-step loops and assertions in a single tool call.

## Verified benchmarks

All figures below come directly from the reproducible harnesses documented in [`BENCHMARKING.md`](https://github.com/salamaashoush/ferridriver/blob/main/BENCHMARKING.md) (`scripts/bench-vs-playwright.sh`). Both tools drive the exact same `chromium_headless_shell-1255` binary with identical `fullyParallel` and worker settings, interleaved after warmup.

### Whole-suite 3-way A/B (`Rust #[ferritest]` vs `ferridriver test` vs `playwright test`)

Measured on Apple M5 Max (18-core), `ferridriver 0.8.1` (release `#[ferritest]` binary and `ferridriver test` on `cdp-pipe`) vs `Playwright 1.65.2` (Node.js), driving the identical `chromium_headless_shell-1255` binary with `fullyParallel` on every runner, medians of 5 runs after warmup:

| Workload | `Rust #[ferritest]` | `ferridriver test` (TS/QuickJS) | `Playwright 1.65.2` (Node.js) |
|----------|---------------------|----------------------------------|-------------------------------|
| Runner dispatch (96 tests, no fixtures, 4w) | **11.6 ms** (57.9× faster) | **29 ms** (23.2× faster) | 672 ms |
| 96 hermetic DOM tests (4 workers) | **1,567 ms** (1.56× faster) | **1,616 ms** (1.51× faster) | 2,439 ms |
| 96 hermetic DOM tests (12 workers) | **1,195 ms** (1.80× faster) | **1,160 ms** (1.85× faster) | 2,149 ms |
| Peak process-tree RSS (96 DOM tests, 4w) | **584 MB** (77% less RAM) | **604 MB** (76% less RAM) | 2.57 GB |

Compiled `#[ferritest]` binaries eliminate JS runtime startup altogether (**11.6 ms** dispatch, **584 MB** peak RSS), while `ferridriver test` runs each TypeScript worker as an in-process thread + QuickJS VM (**29 ms** dispatch, **604 MB** peak RSS) instead of spawning a full Node.js process per worker (**2.57 GB**). Both Ferridriver surfaces scale cleanly to 12 workers (**1,195 ms** / **1,160 ms** vs **2,149 ms**).

### Per-operation median latency

Measured on Apple M5 Max (18-core), `ferridriver 0.8.1` vs `Playwright 1.65.2`, identical `chrome-headless-shell-1255`, medians of 25 runs after warmup (`force: true` on both sides for actions):

| Operation | Ferridriver | Playwright | Speedup (median) |
|-----------|-------------|------------|------------------|
| `locator.boundingBox()` | **0.11 ms** | 1.86 ms | **16.6× faster** |
| `locator.textContent()` | **0.08 ms** | 0.55 ms | **6.5× faster** |
| `locator.fill({ force: true })` | **0.19 ms** | 1.25 ms | **6.5× faster** |
| `locator.allTextContents()` (20 rows) | **0.28 ms** | 0.88 ms | **3.2× faster** |
| `page.screenshot()` | **16.7 ms** | 33.3 ms | **2.0× faster** |

Once tests touch the browser, fresh renderer startup and Blink's first layout are paid by Chromium itself regardless of driver — which is why full browser-bound suites land around **1.51×–1.85×** faster (4–12 workers) alongside up to **57.9×** faster runner dispatch and **76%–77% less memory**.
