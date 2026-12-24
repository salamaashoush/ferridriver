---
title: ferridriver CLI
description: Complete command-line reference for all 19 ferridriver subcommands, global flags, shared runner and browser options, exit codes, and environment variables.
---

# `ferridriver`

A single static binary that drives Chromium, Firefox, WebKit, Safari, Ladybird, and Lightpanda behind one Playwright-shaped API. TypeScript specs, BDD step definitions, the MCP server, the trace viewer, UI mode, and the HTML report all compile into the binary and run offline with zero Node.js required.

## Synopsis

```text
ferridriver [GLOBAL FLAGS] <SUBCOMMAND> [ARGS]
```

| Subcommand | Alias | Purpose |
|------------|-------|---------|
| `ferridriver init` | — | Scaffold a new TypeScript, BDD, or Rust (`--rust`) test project |
| `ferridriver mcp` | — | Run the MCP server (stdio or HTTP) for AI agents |
| `ferridriver annotate` | — | Open a page for a person to pin elements on, or wait for the next batch (`annotate wait`) |
| `ferridriver test` | `t` | Run TypeScript / JavaScript Playwright-style specs (`*.spec.ts`, `*.test.ts`) without Node |
| `ferridriver bdd` | `b` | Run Gherkin features with Rust and / or JS / TS step definitions |
| `ferridriver rust-test` | `rt` | Run Rust `#[ferritest]` harnesses and Cargo tests (`cargo test` / `cargo nextest`) |
| `ferridriver run` | `r` | Execute a JS / TS script with Playwright-style bindings |
| `ferridriver install` | — | Download browser binaries, drivers, and companion tools into the local cache |
| `ferridriver codegen` | — | Record interactions in a browser or live session, or pick an element locator |
| `ferridriver session` | `s` | Manage and drive named long-lived browser sessions (`open`, `attach`, `list`, `close`, `close-all`) |
| `ferridriver browser` | — | Serve a launched Chromium or Firefox browser over its native protocol (`browser serve`) |
| `ferridriver config` | `cfg` | Print the resolved configuration, active layers, and per-key provenance |
| `ferridriver doctor` | — | Verify config, extensions, instance commands, and installed browsers end to end |
| `ferridriver ext` | — | Author, type-check, watch, and generate editor `.d.ts` files for extensions (`check`, `dev`, `types`) |
| `ferridriver trace` | — | Inspect recorded traces: open in the embedded viewer (`view`), print as text (`show`), or list (`ls`) |
| `ferridriver merge-reports` | — | Merge sharded `blob` zips or `stream` `.jsonl` files into one combined report |
| `ferridriver upgrade` | — | Upgrade or switch channels (`--stable`, `--canary`, `--tag`) on the `ferridriver` binary |
| `ferridriver completions` | — | Generate shell completion scripts (`bash`, `zsh`, `fish`, `powershell`, `elvish`) |
| `ferridriver worker` | — | Run a long-lived worker daemon with a warm browser pool and QuickJS bytecode cache |

## Global flags

These flags are accepted before or after any subcommand:

```text
-v, --verbose...           Cumulative log level (-v debug, -vv trace including CDP/protocol frames)
-q, --quiet                Warnings, errors, and final results only — silence progress narration
    --format human|json    Output format for document-producing commands (`json` also renders errors as JSON)
    --json                 Shorthand for `--format json`
    --color auto|always|never
                           Control ANSI color (`auto` disables color on pipes, `NO_COLOR`, or coding agents)
```

### Configuration flags (per-command)

The config-reading commands (`mcp`, `test`, `bdd`, `rust-test`, `run`, `session`, `config`, `doctor`, `ext`, `trace`, `audit`, `merge-reports`, and `worker`) also accept:

```text
-c, --config PATH          Explicit config file (TOML/YAML/JSON/TS) layered on top of discovered config
    --no-inherit           Ignore machine-, user-, and repository-level config layers
                           (also settable via `FERRIDRIVER_NO_INHERIT=1`)
```

:::info Utility commands skip config loading
`init`, `install`, `codegen`, `browser`, `upgrade`, and `completions` do not read configuration files and intentionally do not accept `-c`/`--config` or `--no-inherit`.
:::

## Shared browser and runner flags

### Browser flags

Shared by `mcp`, `test`, `bdd`, `codegen`, `session open`, and `config`:

```text
--browser NAME             chromium | firefox | webkit | safari | ladybird | lightpanda
--backend BACKEND          cdp | juggler | bidi | webkit | webdriver (alias `web-driver`; flag alias `--protocol`; legacy `cdp-pipe`/`cdp-ws`/`cdp-raw` accepted)
--cdp-transport TYPE       pipe (default) | ws (applies to CDP backends)
--headless / --headed      Force headless or headed window mode (overrides config)
--executable-path PATH     Path to a local browser binary
--connect URL              Connect to an already-running browser or WebDriver endpoint
--auto-connect CHANNEL     Discover a running Chrome by channel name (`--connect` takes precedence when both are passed)
--user-data-dir DIR        Persistent Chrome profile directory (used by `--auto-connect`)
```

### Suite runner flags

Shared by `test` and `bdd`:

```text
--project NAME             Run only named `[test.projects]` entries (repeatable)
--fully-parallel           Run the tests of each file in parallel too
-j, --workers N            Parallel worker count or CPU percentage (e.g. `4`, `50%`)
-u, --update-snapshots [MODE]
                           Update snapshots: `all`, `changed` (default for bare `-u`), `missing`, `none`, `default`
--update-source-method METHOD
                           Update snapshots written in a test as a `patch` (default), `3way` or `overwrite`
--ignore-snapshots         Skip screenshot and snapshot comparisons
--shard X/N                Run shard X of N (e.g. `2/4`)
--shard-assignment FILE    JSON map of stable test IDs to 1-based shard indices (requires `--shard`)
--test-id ID               Run only the test matching this stable ID from `--list --format json` (repeatable)
--test-list FILE           File of stable test IDs to run, one per line
--fail-fast                Stop after the first failure
--pass-with-no-tests       Succeed when the selection holds no tests, which otherwise fails
--reporter SPEC            Replace configured reporters (`list`, `line`, `dot`, `progress`, `github`, `tap`,
                           `tap-flat`, `teamcity`, `usage`, `null`, `json`, `junit`, `html`, `blob`, `markdown`,
                           `ctrf`, `perfetto`, `allure`, `rerun`, `cucumber-json`, `messages`, `stream`;
                           optional target `junit=results.xml`, repeatable)
--add-reporter SPEC        Append a reporter to configured reporters (repeatable)
--watch                    Re-run on file changes (interactive split-pane Ratatui TUI on a TTY)
--ui [--ui-port N]         Launch the interactive Web UI workbench (Inspector, Speedboard, Timeline, traces)
--debug [start|fail]       Pause execution and publish the live browser as a scriptable session
                           (bare `--debug` defaults to `start`; forces 1 worker)
```

## `ferridriver init`

```text
ferridriver init [DIR] [--rust | [--ts] [--bdd]] [--agents [claude|cursor|codex|all]]
                 [--config-format toml|yaml|json] [--force]
```

Scaffolds a ready-to-run project in `DIR` (defaults to the current directory):

- **`--rust`**: writes `tests/e2e.rs` (`#[ferritest]` + `ferridriver_test::main!()`) and `ferridriver.toml`, and prints the `Cargo.toml` snippet. Auto-selected when `Cargo.toml` is present unless `--ts` or `--bdd` is passed; conflicts with `--ts` and `--bdd`.
- **`--ts`** (alias `--js`): writes `ferridriver.toml`, `tests/example.spec.ts`, `tests/tsconfig.json`, and bundled `@ferridriver/*` `.d.ts` declarations (default when no `Cargo.toml` is present). Can be combined with `--bdd`.
- **`--bdd`**: scaffolds `tests/features/example.feature` and `tests/steps/example.ts` for `ferridriver bdd`, along with `ferridriver.toml`, `tests/example.spec.ts`, `tests/tsconfig.json`, and bundled `@ferridriver/*` types. Can be combined with `--ts`.
- **`--agents [TARGETS]`**: scaffolds Planner, Generator, and Healer agent definitions wired to Ferridriver's MCP workflow (`snapshot(interactive_only=true)`, `run_script(code_language="ts")`, offline `diagnostics(type="trace_inspect")`, and `ferridriver test`). Accepts `claude` (`.claude/agents/ferridriver-{planner,generator,healer}.md`), `cursor` (`.cursor/rules/ferridriver-agents.mdc`), `codex` (`AGENTS.ferridriver.md`), `all`, or a comma-separated list (for example `--agents claude,cursor`). Passing bare `--agents` defaults to `all`. Existing files are never overwritten unless `--force` is passed.
- **`--force`**: overwrite existing files instead of skipping them.

## `ferridriver mcp`

```text
ferridriver mcp [CONFIG FLAGS] [BROWSER FLAGS]
                [--transport stdio|http] [--host ADDR] [--port N]
                [--token TOKEN]... [--exit-with-stdin]
                [--annotate | --no-annotate | --annotate-mode disabled|local|remote|hybrid]
                [--annotate-token TOKEN]
```

Starts the Model Context Protocol server with 13 tools for coding agents. Binding a non-loopback `--host` requires at least one `--token` (or comma-separated `FERRIDRIVER_MCP_TOKEN`); each distinct token receives its own isolated set of browsers. `--exit-with-stdin` tears down the HTTP server and its browsers when stdin closes.

See [MCP overview](/mcp/overview) and [Client setup](/mcp/setup).

## `ferridriver annotate`

```text
ferridriver annotate [URL] [--browser NAME] [--prompt TEXT] [--output-dir DIR] [--mcp-port N]
                     [--auto-connect | --attach SESSION | --ws-endpoint URL]
ferridriver annotate wait [--session NAME] [--after N] [--timeout SECONDS] [--json]
                          [--mcp-url URL [--token TOKEN]]
```

Opens a browser window with the annotation dock, Chromium unless `--browser` or the config file names another. `--mcp-port` needs Chromium. `annotate wait` blocks until the next batch, prints it, and exits; each run returns the next batch no earlier run has returned. See [Visual annotations](/mcp/annotations).

## `ferridriver test`

```text
ferridriver test [FILES...] [-g, --grep PATTERN] [-G, --grep-invert PATTERN] [--tag NAME]
                 [--last-failed] [--only-changed [REF]] [--list]
                 [--retries N] [--timeout MS] [--max-failures N]
                 [--repeat-each N] [--shuffle [SEED]] [--forbid-only]
                 [--module-alias SPEC=MOD]...
                 [CONFIG FLAGS] [RUNNER FLAGS] [BROWSER FLAGS]
```

Runs Playwright-shaped TypeScript / JavaScript specs (`*.spec.ts`, `*.test.ts`) inside the embedded QuickJS engine — no Node.js required. Supports `path:line` targeting, `--module-alias @playwright/test=@ferridriver/test` for running Playwright suites unmodified, sharding, retries, traces, UI mode, and `--debug`.

## `ferridriver bdd`

```text
ferridriver bdd [FEATURE_GLOB...] [--tags EXPR] [--steps GLOB]...
                [--strict | --no-strict] [--dry-run] [--list]
                [--step-timeout MS] [--order defined|random[:SEED]]
                [--language LANG] [--world-parameters JSON]
                [CONFIG FLAGS] [RUNNER FLAGS] [BROWSER FLAGS]
```

Runs Gherkin `.feature` files (including `path:line` targeting for individual scenarios or Scenario Outline rows) through the same test runner as `ferridriver test` — so `--ui`, `--debug`, `--watch`, `--shard`, `--project`, `-j`/`--workers`, `-u`/`--update-snapshots`, `--reporter`, and all browser flags work identically.

`--steps` loads JavaScript / TypeScript step-definition globs (repeatable; overrides `[test].steps`, defaulting to `steps/**/*.{js,ts}` and `step_definitions/**/*.{js,ts}`). Files are compiled with Oxc (`ferrijs-bundle`) and executed in the embedded QuickJS runtime alongside the built-in Rust step library.

## `ferridriver rust-test`

```text
ferridriver rust-test [FILTER] [-p, --package PACKAGE]... [--workspace] [--test TARGET]... [--lib] [--bins]
                      [-F, --features FEATURES]... [--all-features] [--release] [--list]
                      [--runner nextest|cargo] [--profile PROFILE]
                      [--headed | --headless] [--browser NAME] [--backend BACKEND]
                      [-j, --workers N] [-g, --grep PATTERN] [--tag NAME] [--retries N]
                      [--timeout MS] [--trace MODE] [--video MODE]
                      [--reporter NAME]... [--project NAME]... [--last-failed]
                      [-u, --update-snapshots [MODE]]
                      [--debug [start|fail]]
                      [--watch | --ui [--ui-port N]]
                      [CONFIG FLAGS] [-- PASSTHROUGH...]
```

Runs Rust `#[ferritest]` harness binaries and standard Cargo tests via `cargo nextest` or `cargo test`, forwarding harness flags as `FERRITEST_*` environment variables so ordinary unit tests ignore them cleanly.

- `--debug [start|fail]` pauses a `#[ferritest]` harness binary and publishes its live browser as a session (requires linking `ferridriver-script` in dev-dependencies).
- `--watch` re-runs on `.rs`, `ferridriver.toml`, or `Cargo.toml` edits.
- `--ui` launches the interactive [Web UI workbench](/test-runner/ui-mode) (Inspector, Speedboard, Timeline, visual diffing, and embedded traces) streaming live results from `cargo test` over a Unix socket.

## `ferridriver run`

```text
ferridriver run [SCRIPT|-] [-e, --eval CODE] [--instance NAME [--headed] [--fresh]]
                [-s, --session ID [--context CTX]] [--extension SPEC]...
                [--timeout-ms MS] [--trace]
                [--code [ts|rust|gherkin]] [--code-out FILE] [--as-test] [--report]
                [CONFIG FLAGS] [-- ARGS...]
```

Executes a TypeScript or JavaScript script with Playwright-style globals (`chromium`, `firefox`, `webkit`, `safari`, `ladybird`, `lightpanda`, `request`, `fs`, `commands`). Passing `--session` binds `page`, `context`, and `request` (not `browser`); passing `--instance` binds `browser` as well. Pass `-` to read from stdin or `-e`/`--eval` for inline source. Positional arguments after `--` are exposed as `args`.

- `--code` / `--code-out` / `--as-test` echo every executed action as runnable TypeScript, a `@ferridriver/test` spec, a Rust `#[ferritest]`, or a Gherkin `.feature` file.
- `--report` prints agent-facing Markdown sections (result, emitted code, and live page state for `--session` runs).

## `ferridriver install`

```text
ferridriver install [TARGETS...] [--with-deps] [--no-remove]
                    [--accept-licenses] [--android-api-level N] [--android-sdk DIR]
```

Downloads browser binaries, drivers, and companion tools into the local cache. Defaults to `chromium` when no target is given.

Supported targets (13 total):

| Category | Targets |
|----------|---------|
| Desktop browsers | `chromium`, `chromium-headless-shell`, `firefox`, `webkit`, `safari`, `ladybird`, `lightpanda` |
| WebDriver | `chromedriver` (matched to installed Chromium for classic WebDriver) |
| Mobile | `android` (SDK/emulator components), `android-driver` (UI Automator APKs for `AndroidDevice`), `ios` (iOS Simulator tooling) |
| Companion tools | `axe` (axe-core bundle for accessibility audits), `ffmpeg` (video encoder for Firefox, WebKit, and Chromium screencast capture) |

- `--with-deps`: installs required Linux system libraries via the platform package manager.
- `--no-remove`: retains older cached builds instead of pruning superseded versions.
- `--accept-licenses`, `--android-api-level` (default `35`), `--android-sdk`: options for Android SDK installation.

## `ferridriver codegen`

```text
ferridriver codegen [URL] [-o, --output FILE] [--language ts|rust|gherkin]
                    [--target script|test|plain] [--title TITLE]
                    [--attach SESSION [--context CTX]]
                    [--pick-locator] [BROWSER FLAGS]
```

Opens a headed Chromium browser (or attaches to a live named session with `--attach`), records clicks, fills, selects, and navigations as Playwright-style locators, and writes code to `--output` or stdout. Standalone headed mode launches Chromium directly (`[BROWSER FLAGS]` are accepted for CLI compatibility, but standalone headed mode always uses Chromium).

- `--language`: `ts` (default), `rust` (`#[ferritest]`), or `gherkin` (`.feature`).
- `--target` (for `ts`): `script` (runnable via `ferridriver run` or MCP `run_script`), `test` (`@ferridriver/test` spec; `--title` sets the test title in `--attach` mode), or `plain` (bare steps for `[test] scriptMatch` files).
- `--pick-locator`: opens the page, waits for a click, and prints the generated Playwright-style selector for that element (incompatible with `--attach`).
- Interactive terminal commands (in `--attach` mode): type `visible`, `text`, or `value` + Enter then click an element to record an assertion; `url` / `title` assert the page; `pause` / `record` toggle recording; `stop` or Ctrl+C finishes.

## `ferridriver session`

```text
ferridriver session open ID [URL] [--instance NAME] [--extension SPEC]...
                         [--host ADDR] [--port N] [--exit-with-stdin] [BROWSER FLAGS]
ferridriver session attach ID
ferridriver session list                  # alias: ls
ferridriver session close ID
ferridriver session close-all
```

Hosts a persistent browser in the background under a named session ID so repeated `ferridriver run --session <id>` or `ferridriver codegen --attach <id>` calls reuse the same live pages, cookies, and `vars`. Pass `--host` / `--port` to serve over TCP (non-loopback endpoints require a token from `FERRIDRIVER_SESSION_TOKEN` or an auto-generated token). See [Named sessions](/scripting/named-sessions).

## `ferridriver browser`

```text
ferridriver browser serve [--browser chromium|firefox] [--host ADDR] [--port N]
                          [--token TOKEN] [--ws-path PATH] [--headed]
                          [--executable-path PATH] [--arg SWITCH]...
                          [--proxy URL] [--proxy-bypass HOSTS] [--exit-with-stdin]
```

Launches a browser and serves its native protocol (Chromium DevTools Protocol or Firefox WebDriver BiDi) to remote clients, printing the WebSocket URL on stdout. Clients connect via `ferridriver test --connect`, `chromium().connectOverCDP()`, or `firefox().connect()`.

Binding a non-loopback `--host` enforces token authentication (`--token` or `FERRIDRIVER_BROWSER_TOKEN`, auto-generated if omitted). `--proxy` (or `FERRIDRIVER_BROWSER_PROXY`) routes all browser traffic through an HTTP or SOCKS5 proxy while keeping proxy credentials out of client processes.

## `ferridriver config`

```text
ferridriver config [--resolved] [CONFIG FLAGS] [BROWSER FLAGS]
```

Inspects the resolved configuration stack across machine, user, repository, cwd, `--config`, environment overrides, and CLI flags, showing which layer supplied each key. Pass `--resolved` to print only the merged configuration document (combine with `--json` for scripts).

## `ferridriver doctor`

```text
ferridriver doctor [--instances] [CONFIG FLAGS]
```

Runs end-to-end environment diagnostics: locates config files, verifies installed browsers, loads configured extensions, and checks runtime prerequisites. Pass `--instances` to also execute each configured instance's args/discover commands.

## `ferridriver ext`

```text
ferridriver ext check [PATHS...] [-w, --watch] [--no-typecheck] [--inherit-compiler-options]
ferridriver ext dev   [PATHS...] [--no-typecheck] [--inherit-compiler-options]
ferridriver ext types [-o, --out DIR]
```

- `check`: resolves, type-checks, and loads extensions, reporting registered tools, capabilities, and unmet requirements (exits non-zero on error, suitable for CI).
- `dev`: runs `check` continuously on file save.
- `types`: extracts `@ferridriver/extension` and `@ferridriver/test` `.d.ts` files directly from the binary (defaults to `./node_modules`) so editors get full autocomplete without `npm install`.

## `ferridriver trace`

```text
ferridriver trace view [TRACE] [--port N] [--host ADDR] [--no-open]
ferridriver trace show [TRACE] [--errors] [--limit N] [--hide logs|console|network]...
ferridriver trace ls   [DIR]
```

- `view`: serves the embedded Playwright trace viewer offline and opens `TRACE` (a `trace.zip`, an interrupted trace directory, or an `http(s)` URL; defaults to the newest trace in `outputDir`).
- `show`: prints the trace call tree, timings, errors, console messages, and network requests in the terminal (combine with `--json` for structured output).
- `ls`: lists recorded traces newest-first.

## `ferridriver merge-reports`

```text
ferridriver merge-reports [INPUTS...] [--reporter NAME[=TARGET]]... [--output-dir DIR]
```

Replays every `blob` report archive (`report-*.zip`) and `stream` `.jsonl` file under `INPUTS` through the requested reporters, producing the combined report an unsharded run would have emitted. Exits non-zero if any test in the merged run failed.

```bash
ferridriver test --reporter blob --shard 1/4
ferridriver merge-reports blobs/ --reporter html --reporter junit=test-results/junit.xml
```

## `ferridriver upgrade`

```text
ferridriver upgrade [--check] [--canary | --stable] [--tag TAG] [--force]
```

Downloads and replaces the running `ferridriver` binary in place from GitHub Releases. Use `--check` to inspect available updates without modifying disk, `--canary` to track builds from `main`, `--stable` to return to tagged releases, or `--tag v0.9.0` to pin a specific version.

## `ferridriver completions`

```text
ferridriver completions [bash|elvish|fish|powershell|zsh]
```

Prints a completion script to stdout (detects the shell from `$SHELL` when omitted):

```bash
ferridriver completions zsh > ~/.zfunc/_ferridriver
ferridriver completions bash >> ~/.bashrc
ferridriver completions fish > ~/.config/fish/completions/ferridriver.fish
```

## `ferridriver worker`

```text
ferridriver worker [--stdio | --listen ADDR] [--token SECRET]
                   [--max-browsers N] [--max-runs N] [--max-rss-mb MB]
                   [--idle-timeout SECS] [--exit-with-stdin]
                   [CONFIG FLAGS]
```

Runs a long-lived worker daemon that keeps pre-warmed browser processes keyed by launch fingerprint alongside a content-addressed QuickJS bytecode cache. Each job executes in a fresh ephemeral `BrowserContext` that is unconditionally closed on completion (recycling the parent browser on close timeout, crash, run-count cap, RSS ceiling, or idle TTL).

Speaks UTF-8 JSON frames delimited by a single NUL (`\x00`) byte (up to 64 MiB per frame) over `--stdio` (default) or `--listen <host:port | unix:///path>`. Binding a non-loopback `--listen` address requires `--token` (or `FERRIDRIVER_WORKER_TOKEN`), presented via an initial `worker.auth` command.

Supported verbs: `worker.ping`, `worker.stats`, `worker.run_script`, `worker.audit`, `worker.heap_check`, `worker.recycle`, and `worker.shutdown`.

## Exit status of `test` and `bdd`

| Status | Meaning |
|--------|---------|
| `0` | Every test passed (flaky tests count as passed unless `failOnFlakyTests` is enabled). |
| `1` | At least one test failed. |
| `2` | Usage or configuration error; nothing ran. |
| `3` | Interrupted by SIGINT or SIGTERM. In-flight tests finish and report; a second signal exits immediately. |
| `4` | Infrastructure failure: browser failed to launch, worker crashed, or web server failed to start. |

See [Reporters](/test-runner/reporters) for the full reporter catalog and configuration options.

## Environment variables

| Variable | Purpose |
|----------|---------|
| `RUST_LOG` | Standard tracing filter (highest priority), e.g. `RUST_LOG=warn,ferridriver::cdp=trace`. |
| `FERRIDRIVER_DEBUG` | Category filter when `RUST_LOG` is unset (`*`/`all`, `cdp`, `napi`, `step`/`steps`, `hook`/`hooks`, `worker`, `fixture`, `reporter`, `action`, `runner`, or arbitrary Rust tracing target names). |
| `FERRIDRIVER_NO_INHERIT` | Set to `1` to disable config layer inheritance (equivalent to `--no-inherit`, propagates to child processes). |
| `FERRIDRIVER_PROFILE` | `chrome` writes `trace-{pid}.json` (requires building `ferridriver-cli` with `--features profiling`). |
| `FERRIDRIVER_TRACE_FILE` | Override Chrome trace output path. |
| `FERRIDRIVER_BROWSERS_PATH` | Override the browser binary cache directory. |
| `FERRIDRIVER_WEBKIT` | Override the Playwright WebKit binary path. |
| `FERRIDRIVER_MCP_TOKEN` | Comma-separated bearer tokens for `ferridriver mcp --transport http`. |
| `FERRIDRIVER_ANNOTATE_TOKEN` | Bearer token for the `/annotate/*` endpoints of `ferridriver mcp --annotate-mode remote`. |
| `FERRIDRIVER_BROWSER_TOKEN` | Bearer token for `ferridriver browser serve`. |
| `FERRIDRIVER_BROWSER_PROXY` | Upstream proxy URL (with optional credentials) for `ferridriver browser serve`. |
| `FERRIDRIVER_SESSION_TOKEN` | Bearer token for TCP `ferridriver session open --host ...`. |
| `FERRIDRIVER_WORKER_TOKEN` | Shared secret for `ferridriver worker --listen ...`. |
| `LADYBIRD_PATH` | Path to the Ladybird executable (its `WebDriver` binary must sit beside it). |
| `LIGHTPANDA_PATH` | Path to the Lightpanda executable. |
| `FERRIDRIVER_INSTALL_DIR` | Target directory for `install.sh`. |

## Install the binary

```bash
# Prebuilt binary (recommended)
curl -fsSL https://raw.githubusercontent.com/salamaashoush/ferridriver/main/install.sh | bash

# Or build from crates.io (Rust 1.98+)
cargo install ferridriver-cli --locked
```
