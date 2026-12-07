---
title: Test runner
description: Unified Playwright-shaped test runner for TypeScript specs, Rust tests, BDD features, and plain scripts with parallel workers, auto-retrying assertions, traces, and UI mode.
---

# Test runner

Ferridriver ships a unified, Playwright-shaped test runner built in Rust. It executes the same worker pool, fixture lifecycle, auto-retrying assertions, tracing, and reporting pipeline across every authoring style:

- **TypeScript & JS specs** (`ferridriver test`, `@ferridriver/test`) — zero Node.js or Bun required; Oxc (`ferrijs-bundle`) compiles specs into cached QuickJS bytecode.
- **Rust tests** (`#[ferritest]`, `ferridriver-test`) — native `cargo test` and `ferridriver rust-test` harnesses with shared domain types and in-process servers.
- **BDD / Gherkin** (`ferridriver bdd`) — `.feature` files backed by Rust or JavaScript / TypeScript step definitions.
- **Plain scripts** (`scriptMatch`) — zero-boilerplate top-level `await` checks with `page`, `expect`, and `test` already in scope.

## Capabilities

- **Parallel workers.** Runs `N` workers with MPMC work-stealing dispatch, launching each worker's browser concurrently (`tokio::join!`) to save 80–100 ms per extra worker on warm machines.
- **Serial & locked suites.** `SuiteMode::Serial` (Rust) and `test.describe.serial` (TS) run tests in order and skip remaining tests on first failure; named `lock` groups serialize only tests that share a resource.
- **Auto-retrying assertions.** `expect()` polls in Rust on Playwright's schedule (`100, 250, 500, 1000, 1000, ...` ms) — **68+ matchers in Rust** (46+ web-first, HTTP, snapshot, and poll matchers plus 22 Jest value matchers) and **54+ built-ins in JS/TS**.
- **Scoped fixtures & hooks.** Dependency-injected fixtures (`global`, `worker`, `test`) with automatic LIFO teardown, plus `beforeAll`, `afterAll`, `beforeEach`, and `afterEach` hooks.
- **Retries with flaky detection.** Failed tests re-run immediately or in isolation; a test that passes on a later attempt is reported as `Flaky`.
- **Interactive UI, watch TUI & live debugging.** Launch `--ui` for a localhost workbench with Inspector, Speedboard, Timeline, visual diffing with a 1:1 pixel zoom loupe, and embedded traces, `--watch` for a split-pane terminal TUI, or pause a test in place with `--debug` / `--debug=fail` to inspect the live browser via [named sessions](/scripting/named-sessions). See [UI mode & watch TUI](/test-runner/ui-mode).
- **Traces & snapshots.** Record Playwright-compatible ZIP traces and inspect them locally with `ferridriver trace view` (embedded viewer), `ferridriver trace show` (terminal summary), or `ferridriver trace ls`. Compare text `.snap` files, ARIA trees, and pixel-diff PNG screenshots.
- **Composable reporters.** Multiplex events to `list`, `line`, `dot`, `progress`, `json`, `junit`, `html`, `blob` + `merge-reports`, `stream`, `github`, `markdown`, `tap`, `teamcity`, `ctrf`, `perfetto`, `allure`, `rerun`, `cucumber-json`, `messages`, `usage`, or custom TS reporters. Pass `--reporter` to replace configured reporters or `--add-reporter` to append one.
- **Selection, sharding & ordering.** Filter runs with `--grep`, `--grep-invert` (`-G`), `--tag`, `--project`, `--last-failed`, `--only-changed`, `--forbid-only`, and `--shard X/N`. Randomize execution order with `--shuffle` and reproduce any run with `--shuffle <seed>`.

## Where to go next

- [TypeScript & JS specs](/test-runner/typescript) — `@ferridriver/test`, custom fixtures, Playwright compatibility via `--module-alias`, `--ui`, and `--debug`.
- [Rust tests](/test-runner/rust) — `#[ferritest]`, `ferridriver_test::main!()`, `cargo test`, and `ferridriver rust-test`.
- [Testing Rust web apps](/test-runner/frameworks) — copy-paste guides for Axum, Loco, Ferro, Actix-web, Leptos, Dioxus, and HTMX.
- [Plain scripts](/test-runner/scripts) — run boilerplate-free checks via `scriptMatch`.
- [BDD / Gherkin](/bdd/overview) — feature files with Rust or JS/TS step definitions via `ferridriver bdd`.
- [`expect` matchers](/test-runner/expect) — complete Rust and TypeScript assertion reference.
- [Fixtures and hooks](/test-runner/fixtures-and-hooks) — scoped dependency injection and test lifecycle.
- [UI mode & watch TUI](/test-runner/ui-mode) — interactive `--ui` localhost workbench, Speedboard, worker Timeline, 1:1 pixel zoom loupe, and `--watch` split-pane terminal TUI.
- [Reporters](/test-runner/reporters) — built-in formats, sharded `blob` merging, and custom TypeScript reporters.
- [Configuration](/test-runner/config) — `ferridriver.{toml,yaml,json}` and `ferridriver.config.ts`, projects, `use`, media modes, and bundler options.
