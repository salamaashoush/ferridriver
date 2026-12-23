---
title: Introduction
description: Overview of ferridriver — a single Rust browser automation engine powering Rust tests, zero-Node TypeScript specs, Gherkin BDD, NAPI-RS bindings, and a 13-tool MCP server across 6 desktop browsers and mobile targets.
---

# Introduction

ferridriver is a browser automation stack written in Rust with a Playwright-compatible API. A single core crate (`ferridriver`) implements `Browser`, `BrowserContext`, `Page`, `Frame`, `Locator`, and `ElementHandle`.

Everything above the core — the Rust test runner, the zero-Node TypeScript test runner, the BDD framework, the MCP server, the interactive code generator, the trace viewer, and the Node/Bun NAPI binding — is a thin layer over that same engine. There is no second browser implementation and no JSON-RPC sidecar.

## Choose your path

Pick the workflow that matches how your team ships:

| If you are... | Start here | What you get |
|---|---|---|
| **Rust web developer** | [Testing Rust web apps](/test-runner/frameworks) | `#[ferritest]`, `&Page` injection, in-process `AppServer` for Axum / Actix / Loco / Leptos / HTMX, zero Node.js |
| **Playwright / TypeScript developer** | [TypeScript test runner](/test-runner/typescript) | Run Playwright-style `.spec.ts` suites natively via `ferridriver test` on embedded QuickJS — no Node.js required |
| **QA / BDD team** | [BDD overview](/bdd/overview) | Native Gherkin 6+ runner (`ferridriver bdd`) with 163 built-in steps, Rust or TypeScript step bodies, and `playwright-bdd` fixture ergonomics |
| **AI / MCP builder** | [MCP overview](/mcp/overview) | Single-binary 13-tool MCP server (`ferridriver mcp`), sandboxed `run_script`, and WebMCP support over stdio or HTTP |

## What ships

| Component | Crate / package / command | Purpose |
|---|---|---|
| **Single CLI binary** | [`ferridriver-cli`](https://crates.io/crates/ferridriver-cli) (`ferridriver`) | `init`, `test`, `rust-test`, `bdd`, `run`, `mcp`, `codegen`, `session`, `trace`, `merge-reports`, `install`, `upgrade`, `config`, `browser`, `doctor`, `ext`, `completions` |
| **Rust library & runner** | [`ferridriver`](https://crates.io/crates/ferridriver), [`ferridriver-test`](https://crates.io/crates/ferridriver-test), [`ferridriver-expect`](https://crates.io/crates/ferridriver-expect) | Core browser API, `#[ferritest]` parallel runner, scoped fixtures, hooks, and auto-retrying assertions |
| **Zero-Node TS/JS runner** | [`@ferridriver/test`](https://www.npmjs.com/package/@ferridriver/test) + `ferridriver test` | Playwright-compatible TypeScript/JavaScript specs compiled with Oxc (`ferrijs-bundle`) and executed on embedded QuickJS |
| **Node / Bun browser API** | [`@ferridriver/node`](https://www.npmjs.com/package/@ferridriver/node) | NAPI-RS bindings exposing the Rust engine directly to Node.js and Bun automation scripts |
| **BDD framework** | [`ferridriver-bdd`](https://crates.io/crates/ferridriver-bdd) + `ferridriver bdd` | Native Gherkin runner supporting Rust and JS/TS step definitions, `bindSteps`, and `playwright-bdd` workflows |
| **MCP server** | [`ferridriver-mcp`](https://crates.io/crates/ferridriver-mcp) + `ferridriver mcp` | 13-tool MCP server over stdio or Streamable HTTP with `run_script` and WebMCP tool discovery |
| **Code generator** | [`ferridriver-codegen`](https://crates.io/crates/ferridriver-codegen) + `ferridriver codegen` | Interactive recorder that emits runnable TypeScript scripts/specs, Rust `#[ferritest]`, or Gherkin |
| **Offline trace & UI viewer** | [`ferridriver-viewer`](https://crates.io/crates/ferridriver-viewer) + `ferridriver trace` / `--ui` | Embedded trace viewer, UI mode, and HTML report compiled straight into the CLI binary |

## Browsers, protocols, and targets

ferridriver drives **6 desktop browsers** and **2 mobile targets** behind one unified API using **5 wire protocols** across **6 backends** (`cdp-pipe`, `cdp-ws`, `webkit`, `juggler`, `bidi`, and `webdriver`):

- **Chromium / Chrome** — CDP over pipes (`cdp-pipe`, default) or WebSocket (`cdp-ws`), using `chrome-headless-shell` by default when headless. Also supports WebDriver BiDi (`bidi`) and Classic WebDriver (`webdriver` / `chromedriver`) in connect-only mode (`--connect`).
- **Firefox** — Playwright's build over Juggler (`juggler`), installable with `ferridriver install firefox`, or Mozilla's own over WebDriver BiDi (`bidi`) with the channel `moz-firefox`.
- **Playwright WebKit** — Playwright WebKit Inspector protocol (`webkit`) on Linux, macOS, and Windows.
- **Real Safari** — W3C Classic WebDriver (`webdriver`) or BiDi on macOS.
- **Ladybird** — WebDriver BiDi (`bidi`) or Classic WebDriver (`webdriver`) on Linux and macOS.
- **Lightpanda** — headless-only CDP over WebSocket (`cdp-ws`) on Linux and macOS.
- **Android & iOS** — real devices and emulators via ADB (`ferridriver-adb`) for Android Chrome and WebView, plus iOS Simulator on macOS.

## What's in the box

- **Auto-waiting built into Rust.** Pre-action actionability checks (attached, visible, enabled, position-stable, hit-test) and Playwright-schedule `expect` polling (`100, 250, 500, 1000` ms) run in Rust.
- **Parallel isolation by default.** One long-lived browser per worker, a fresh `BrowserContext` per test, concurrent worker launches, and MPMC work-stealing dispatch.
- **Full testing ergonomics.** Scoped dependency-injected fixtures, inherited lifecycle hooks, retries with flaky detection, text and pixel snapshots, video recording, Playwright-compatible traces, sharding with `blob` merging, and terminal / HTML / JSON / JUnit / Cucumber reporters.

## Where to go next

- [Installation](/guide/installation) — install the CLI, libraries, and browsers.
- [Quickstart](/guide/quickstart) — get a working flow running in Rust, TypeScript, BDD, or MCP.
- [Architecture](/guide/architecture) — see how the engine, runners, and wire protocols fit together.
- [Migrating from Playwright](/concepts/migrating-from-playwright) — run existing suites directly or port step-by-step.
