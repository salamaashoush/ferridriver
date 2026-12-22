---
title: Rust API reference
description: Overview of Ferridriver's 29 publishable Rust crates at v0.9.0, docs.rs links, and the ferridriver and ferridriver-test preludes.
---

# Rust API reference

Ferridriver `v0.9.0` is organized into **29 publishable crates** on [crates.io](https://crates.io/) with full rustdoc on [docs.rs](https://docs.rs/) (requires Rust `1.98.0+`, edition 2024).

## Primary crates

| Crate | docs.rs | Purpose |
|-------|---------|---------|
| [`ferridriver`](https://crates.io/crates/ferridriver) | [docs](https://docs.rs/ferridriver/0.9.0) | Core Playwright-shaped browser automation: `Browser`, `BrowserContext`, `Page`, `Frame`, `Locator`, `ElementHandle`, `Route`, `Tracing`, `Clock`, `devices`, `android`, `ios` |
| [`ferridriver-test`](https://crates.io/crates/ferridriver-test) | [docs](https://docs.rs/ferridriver-test/0.9.0) | E2E test runner, `TestRunner`, `Harness`, `AppServer`, typed fixtures, hooks, parallel workers, snapshots, and reporters |
| [`ferridriver-test-macros`](https://crates.io/crates/ferridriver-test-macros) | [docs](https://docs.rs/ferridriver-test-macros/0.9.0) | Proc macros: `#[ferritest]`, `#[ferritest_each]`, `#[ferritest_suite]`, `#[fixture]`, `#[before_each]`, `#[after_each]`, `#[before_all]`, `#[after_all]` |
| [`ferridriver-expect`](https://crates.io/crates/ferridriver-expect) | [docs](https://docs.rs/ferridriver-expect/0.9.0) | Auto-retrying DOM/page/locator matchers, Jest-compatible value matchers, and asymmetric matchers |
| [`ferridriver-bdd`](https://crates.io/crates/ferridriver-bdd) | [docs](https://docs.rs/ferridriver-bdd/0.9.0) | Gherkin/Cucumber runner, `BrowserWorld`, step registry, `bdd_main!()`, and built-in step library |
| [`ferridriver-bdd-macros`](https://crates.io/crates/ferridriver-bdd-macros) | [docs](https://docs.rs/ferridriver-bdd-macros/0.9.0) | Proc macros: `#[given]`, `#[when]`, `#[then]`, `#[step]`, `#[before]`, `#[after]`, `#[param_type]` |
| [`ferridriver-config`](https://crates.io/crates/ferridriver-config) | [docs](https://docs.rs/ferridriver-config/0.9.0) | Layered configuration loader (`FerridriverConfig`, `TestConfig`, `McpConfig`, `BrowserConfig`, `ProjectConfig`, `WebServerConfig`) |
| [`ferridriver-cli`](https://crates.io/crates/ferridriver-cli) | [docs](https://docs.rs/ferridriver-cli/0.9.0) | Single-binary CLI entry point (`ferridriver`) |

## Tooling, analysis, and runtime crates

| Crate | docs.rs | Purpose |
|-------|---------|---------|
| [`ferridriver-mcp`](https://crates.io/crates/ferridriver-mcp) | [docs](https://docs.rs/ferridriver-mcp/0.9.0) | Model Context Protocol server (`McpServer`, stdio and Streamable HTTP transports, extension router) |
| [`ferridriver-script`](https://crates.io/crates/ferridriver-script) | [docs](https://docs.rs/ferridriver-script/0.9.0) | Sandboxed QuickJS scripting runtime, pure-Rust Oxc (`ferrijs-bundle`) compiler, bytecode cache, and Playwright-shaped JS bindings |
| [`ferridriver-testjs`](https://crates.io/crates/ferridriver-testjs/0.9.0) | [docs](https://docs.rs/ferridriver-testjs/0.9.0) | TypeScript / JavaScript `@ferridriver/test` front-end for the native test runner |
| [`ferridriver-codegen`](https://crates.io/crates/ferridriver-codegen) | [docs](https://docs.rs/ferridriver-codegen/0.9.0) | Interactive action recorder, locator picker, and TypeScript / Rust / Gherkin emitters |
| [`ferridriver-adb`](https://crates.io/crates/ferridriver-adb) | [docs](https://docs.rs/ferridriver-adb/0.9.0) | ADB wire-protocol client and Android UI Automator driver |
| [`ferridriver-perf`](https://crates.io/crates/ferridriver-perf) | [docs](https://docs.rs/ferridriver-perf/0.9.0) | Chrome performance trace parser and 19 DevTools-compatible insights in pure Rust |
| [`ferridriver-heap`](https://crates.io/crates/ferridriver-heap) | [docs](https://docs.rs/ferridriver-heap/0.9.0) | V8 heap snapshot analysis: retained sizes, dominators, diffs, and retaining paths |
| [`ferridriver-audits`](https://crates.io/crates/ferridriver-audits) | [docs](https://docs.rs/ferridriver-audits/0.9.0) | Audits of live pages: performance, page quality, security, and heap snapshots |
| [`ferridriver-annotate`](https://crates.io/crates/ferridriver-annotate) | [docs](https://docs.rs/ferridriver-annotate) | Visual annotation of live pages for people and coding agents |
| [`ferridriver-trace`](https://crates.io/crates/ferridriver-trace) | [docs](https://docs.rs/ferridriver-trace/0.9.0) | Read, summarize, and redact Playwright v8 trace archives and format selectors as locators |
| [`ferridriver-viewer`](https://crates.io/crates/ferridriver-viewer) | [docs](https://docs.rs/ferridriver-viewer/0.9.0) | Embedded Playwright-compatible trace viewer, UI mode, recorder, and HTML report web apps |
| [`ferridriver-install`](https://crates.io/crates/ferridriver-install) | [docs](https://docs.rs/ferridriver-install/0.9.0) | Browser binary, driver, and runtime downloader and cache manager |
| [`ferridriver-session`](https://crates.io/crates/ferridriver-session) | [docs](https://docs.rs/ferridriver-session/0.9.0) | Named browser session registry, IPC server, and CLI client |

## Protocol and foundation crates

The lower-level crates powering the workspace are also published for embedders and custom integrations:

- [`ferridriver-error`](https://docs.rs/ferridriver-error/0.9.0) — shared `FerriError` taxonomy and `Result<T>`
- [`ferridriver-driver`](https://docs.rs/ferridriver-driver/0.9.0) — backend-agnostic URL matching, budgets, frame cache, TOTP, permissions, and screencast helpers
- [`ferridriver-process`](https://docs.rs/ferridriver-process/0.9.0) — cross-platform browser process-group lifecycle and reaper watchdog
- [`ferridriver-transport`](https://docs.rs/ferridriver-transport/0.9.0) — WebDriver BiDi WebSocket and Playwright WebKit NUL-delimited pipe transports
- [`ferridriver-types`](https://docs.rs/ferridriver-types/0.9.0) — bundled TypeScript `.d.ts` declarations, Playwright device registry, and keyboard layouts
- [`ferridriver-cdp-proto`](https://docs.rs/ferridriver-cdp-proto/0.9.0), [`ferridriver-bidi-proto`](https://docs.rs/ferridriver-bidi-proto/0.9.0), [`ferridriver-webkit-proto`](https://docs.rs/ferridriver-webkit-proto/0.9.0), [`ferridriver-webdriver-proto`](https://docs.rs/ferridriver-webdriver-proto/0.9.0) — strongly typed protocol definitions for CDP, WebDriver BiDi, WebKit Inspector, and W3C Classic WebDriver

:::info Non-published workspace crates
`ferridriver-node` is a `cdylib` NAPI-RS addon distributed on npm as [`@ferridriver/node`](/api/typescript), not on crates.io. `ferridriver-fixtures` and `ferridriver-gate` are internal test/CI support crates.
:::

## Preludes

### `ferridriver::prelude::*`

For standalone Rust browser automation binaries or libraries using `ferridriver` directly:

- **Entry points & handles:** `chromium`, `firefox`, `webkit`, `BrowserType`, `Browser`, `ContextRef`, `Page`, `Frame`, `Locator`
- **HTTP & routing:** `HttpClient`, `HttpResponse`, `Route`, `FulfillResponse`, `ContinueOverrides`, `UrlMatcher`
- **Common options & errors:** `FerriError`, `Result`, `FilePayload`, `LoadState`, `MediaOverride`, `MouseButton`, `SelectOptionValue`, `StorageStateInput`, `ViewportOption`

```rust title="src/main.rs"
use ferridriver::prelude::*;

#[tokio::main]
async fn main() -> Result<()> {
    let browser = chromium().launch(Default::default()).await?;
    let page = browser.new_page_with_url("https://example.com").await?;
    println!("{}", page.title().await?);
    browser.close().await?;
    Ok(())
}
```

### `ferridriver_test::prelude::*`

For `#[ferritest]` E2E test suites:

- **Macros:** `#[ferritest]`, `#[ferritest_each]`, `#[ferritest_suite]`, `#[fixture]`, `#[before_each]`, `#[after_each]`, `#[before_all]`, `#[after_all]`
- **Harness & fixtures:** `AppServer`, `Harness`, `ShutdownSignal`, `TestContext`, `Fixture`, `FixturePool`, `Context`, `TestFailure`, `TestInfo`, `step`
- **Assertions:** `expect`, `expect_configured`, `expect_poll`, `expect_value`, `to_pass`, `LocatorSnapshotMatchers`, `PageSnapshotMatchers`, `ScreenshotMatcherOptions`, `CheckedOptions`, `HaveCssOptions`, `InViewportOptions`, `TextMatchOptions`
- **Browser types & helpers:** `Browser`, `BrowserContext` (`ContextRef`), `Page`, `Frame`, `FrameLocator`, `Locator`, `Route`, `FulfillResponse`, `UrlMatcher`, `HttpClient`, `HttpResponse`, `FerriError`, `Arc`, `Duration`, `serde_json::json`, plus option types (`FilePayload`, `LoadState`, `MediaOverride`, `Modifier`, `MouseButton`, `Role`, `ScreenshotFormat`, `SelectOptionValue`, `StorageStateInput`, `StringOrRegex`, `ViewportConfig`, `ViewportOption`, `WaitState`)

```rust title="tests/e2e.rs"
use ferridriver_test::prelude::*;

#[ferritest]
async fn checks_homepage(page: &Page) -> ferridriver_test::Result<()> {
    page.goto("https://example.com").await?;
    expect(page.get_by_role("heading"))
        .timeout(2_000)
        .to_have_text("Example Domain")
        .await?;
    Ok(())
}

ferridriver_test::main!();
```

Looking for the TypeScript / JavaScript APIs? See the [TypeScript API reference](/api/typescript).
