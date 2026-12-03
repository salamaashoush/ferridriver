---
title: Architecture
description: How ferridriver's single Rust browser core connects to the Rust and TypeScript test runners, BDD, MCP, codegen, embedded trace viewer, and 4 wire protocols.
---

# Architecture

ferridriver is a single Rust engine wrapped in multiple frontends. The Rust test runner, TypeScript test runner, BDD framework, MCP server, code generator, trace viewer, and Node/Bun NAPI binding do not duplicate browser logic — they all dispatch to the same core crate. That shared core is where both consistency and speed come from.

## Layers

```mermaid
flowchart TB
  N["@ferridriver/node\n(NAPI-RS for Node / Bun)"]

  subgraph Frontends [CLI & Test Frontends]
    CLI["ferridriver-cli\n(init · test · rust-test · bdd · run · mcp · codegen · trace · install)"]
    TJS["ferridriver-testjs\n(Playwright-style TS specs)"]
    TEST["ferridriver-test\n(TestRunner · workers · fixtures · reporters)"]
    BDD["ferridriver-bdd\n(Gherkin parser & executor)"]
    EX["ferridriver-expect\n(68+ Rust matchers)"]
    MCP["ferridriver-mcp\n(13 tools + WebMCP)"]
    CG["ferridriver-codegen\n(recorder & emitters)"]
    VW["ferridriver-viewer\n(embedded trace viewer & UI mode)"]
    SCR["ferridriver-script\n(embedded QuickJS: TS specs · BDD · run_script · extensions)"]
  end

  subgraph Analysis [Diagnostics & Audits]
    PERF["ferridriver-perf\n(CWV · Lantern)"]
    HEAP["ferridriver-heap\n(V8 heap snapshots)"]
    AUD["ferridriver-audits\n(axe · security · SEO)"]
  end

  Core["ferridriver (core)\nBrowser · BrowserContext · Page · Frame · Locator · ElementHandle"]

  subgraph Backends [Wire Protocols & Mobile]
    direction LR
    B1["CDP (pipe / ws)\nChromium · Headless Shell · Lightpanda"]
    B2["WebKit Inspector\nPlaywright WebKit"]
    B3["WebDriver BiDi\nFirefox · Safari · Ladybird · Chromium"]
    B4["Classic WebDriver\nSafari · Ladybird · ChromeDriver"]
    B5["Mobile\nferridriver-adb (Android/WebView) · iOS Simulator"]
  end

  N --> Core
  CLI --> TJS
  CLI --> BDD
  CLI --> MCP
  CLI --> CG
  CLI --> VW
  TJS --> TEST
  TJS --> SCR
  BDD --> TEST
  BDD --> SCR
  MCP --> Core
  MCP --> SCR
  CG --> Core
  TEST --> Core
  TEST --> EX
  EX --> Core
  SCR --> Core
  SCR --> EX
  PERF --> Core
  HEAP --> Core
  AUD --> Core
  Core --> B1
  Core --> B2
  Core --> B3
  Core --> B4
  Core --> B5

  classDef rustLayer fill:#fef3c7,stroke:#b45309,color:#1c1917
  classDef analysisLayer fill:#dbeafe,stroke:#1e40af,color:#0f172a
  classDef coreLayer fill:#dcfce7,stroke:#15803d,color:#052e16
  classDef backendLayer fill:#ede9fe,stroke:#6d28d9,color:#1e1b4b
  class N,CLI,TJS,TEST,BDD,EX,MCP,CG,VW,SCR rustLayer
  class PERF,HEAP,AUD analysisLayer
  class Core coreLayer
  class B1,B2,B3,B4,B5 backendLayer
```

A Rust `#[ferritest]`, a TypeScript spec in `ferridriver test`, a Gherkin step in `ferridriver bdd`, an MCP `run_script` call, and a Node.js `page.locator(...).click()` all converge on the exact same `Page::click` in `ferridriver`.

## Wire protocols and targets

| Protocol | Transport | Targets | Default? |
|---|---|---|---|
| `cdp` | OS pipes (Unix fd 3/4, Windows `--remote-debugging-io-pipes`; default) or WebSocket (`ws`) | Chromium (`chrome-headless-shell` when headless), Chrome, Lightpanda (`ws`) | Yes |
| `webkit` | NUL-delimited JSON over Inspector pipe (`pw_run.sh` / `Playwright.exe`) | Playwright WebKit (Linux, macOS, Windows) | |
| `bidi` | WebDriver BiDi over WebSocket | Firefox, Safari, Ladybird, Chromium (`--connect`) | |
| `webdriver` | W3C Classic WebDriver over HTTP | Safari, Ladybird, Chromium (`chromedriver`, `--connect`), Selenium/Appium grids | |
| Mobile | ADB wire protocol (`ferridriver-adb`) / managed Appium + XCUITest over Classic WebDriver | Android Chrome & WebView, iOS Simulator (macOS) | |

Backends dispatch through concrete Rust enums (`AnyBrowser`, `AnyPage`, `AnyElement`, selected by `BackendKind`), not trait objects. Calls monomorphize to a single backend path with zero vtable lookup, allowing the compiler to inline across the boundary.

See [Backends](/concepts/backends) for guidance on choosing a backend or browser target.

## Test execution pipeline

Every test — Rust `#[ferritest]`, parameterized `#[ferritest_each]`, TypeScript `ferridriver test` specs, and Gherkin scenarios — flows through one execution pipeline: `TestRunner::run()`.

- `ferridriver-testjs` compiles TypeScript spec graphs with Oxc (`ferrijs-bundle`) into QuickJS bytecode once (persisted in a content-hashed disk cache), and translates them into a `TestPlan`.
- `ferridriver-bdd` parses `.feature` files into the same `TestPlan` and executes Rust or QuickJS-backed step bodies inside the same workers.

```mermaid
flowchart LR
  plan["TestPlan\n(suites + tests)"] --> filter["filter\nshard · grep · tag · only · last-failed"]
  filter --> dag["validate\nfixture DAG"]
  dag --> setup["run\nglobal setup"]
  setup --> disp(["Dispatcher\nMPMC work-stealing channel"])

  disp --> W0["Worker 0\nBrowser"]
  disp --> W1["Worker 1\nBrowser"]
  disp --> W2["Worker 2\nBrowser"]
  disp --> W3["Worker 3\nBrowser"]

  W0 --> collect["collect results\n+ retry failed tests"]
  W1 --> collect
  W2 --> collect
  W3 --> collect

  collect --> teardown["run\nglobal teardown"]
  teardown --> out["exit code"]

  classDef stage fill:#fef3c7,stroke:#b45309,color:#1c1917
  classDef worker fill:#dcfce7,stroke:#15803d,color:#052e16
  classDef router fill:#ede9fe,stroke:#6d28d9,color:#1e1b4b
  class plan,filter,dag,setup,collect,teardown,out stage
  class W0,W1,W2,W3 worker
  class disp router
```

Key properties of this pipeline:

- **Concurrent browser startup.** Workers launch their browsers concurrently via `tokio::join!`, overlapping startup latency across workers.
- **Work-stealing dispatch.** Workers pull items from an MPMC channel as they finish, so fast workers pick up more tests automatically.
- **Worker-agnostic retries.** Failed tests are re-enqueued onto the shared queue so any idle worker can run the retry.

## A single test, end to end

```mermaid
sequenceDiagram
  autonumber
  participant D as Dispatcher
  participant W as Worker
  participant B as Browser
  participant Ctx as BrowserContext
  participant P as Page
  participant T as Test body

  D->>W: WorkItem(test)
  W->>B: ensure launched (once per worker)
  W->>Ctx: create fresh context
  Ctx->>P: new page
  W->>W: resolve fixtures (browser, context, page, request, test_info)
  W->>T: beforeEach
  W->>T: run test body
  T->>P: actions + assertions (auto-wait)
  W->>T: afterEach
  alt on failure
    W->>P: screenshot / trace / video
  end
  W->>Ctx: close
  W->>D: result (Passed / Failed / Flaky / Skipped)
```

Notice three guarantees:

- The `Browser` survives across tests on a worker; the `BrowserContext` is created fresh and closed after every test.
- `afterEach` hooks and fixture teardowns run in LIFO order even when the test body fails.
- Retries re-enter the dispatcher cleanly with a fresh context, possibly on a different worker.

## Why the architecture looks like this

- **One engine, many frontends.** Adding a test style, reporter, or MCP tool does not fork browser automation. Every frontend translates into `TestPlan` or calls `ferridriver` directly.
- **Rust owns the hot path.** Selector parsing, actionability checks, CDP/BiDi/WebKit framing, and `expect` retry loops all run in Rust. TypeScript `test()` and `expect()` run natively inside the embedded QuickJS engine (`ferridriver-script`) directly over `ferridriver-expect` — with no Node.js process and no IPC hop. Meanwhile, `@ferridriver/node` exposes the core browser API to external Node.js/Bun scripts via NAPI-RS.
- **Per-worker browser, per-test context.** Launching a browser is expensive; creating a `BrowserContext` is cheap. Amortize the browser across a worker and refresh the context for every test.
- **Zero-dependency tooling.** The trace viewer, UI mode, and HTML report live in `ferridriver-viewer` and are compiled directly into the CLI binary, so `ferridriver trace view` and `--ui` work completely offline.

For the full 32-crate workspace layout, see the [Project layout table in the repository README](https://github.com/salamaashoush/ferridriver#project-layout).
