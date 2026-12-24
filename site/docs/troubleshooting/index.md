---
title: Troubleshooting
description: Common fixes for Ferridriver installation, browser launches, test timeouts, strict locators, MCP scripting permissions, CI speed, and worker tuning.
---

# Troubleshooting

Common failures and their fixes. If your issue is not listed here, open an issue at [github.com/salamaashoush/ferridriver/issues](https://github.com/salamaashoush/ferridriver/issues) with the output of `ferridriver -vv ...` and a minimal reproduction.

Start any diagnosis with:

```bash
ferridriver doctor
```

## Installation

### `command not found: ferridriver`

The binary is not on your `PATH`. The install script places `ferridriver` in `$HOME/.ferridriver/bin` (override with `FERRIDRIVER_INSTALL_DIR`); `cargo install` places it in `$HOME/.cargo/bin`.

```bash
export PATH="$HOME/.ferridriver/bin:$HOME/.cargo/bin:$PATH"
```

### `cargo install ferridriver-cli` fails on Linux

Building from source requires Rust `1.98.0+`, `pkg-config`, and `libclang-dev` for transitive dependencies (or install the prebuilt binary via `install.sh` to skip compilation):

```bash
sudo apt-get install -y pkg-config libclang-dev   # Debian / Ubuntu
sudo pacman -S pkgconf clang                      # Arch
sudo dnf install pkg-config clang-devel           # Fedora
```

### `ferridriver install chromium` hangs or times out

Behind a corporate proxy, export `HTTPS_PROXY` and `HTTP_PROXY` before running. Ferridriver retries downloads automatically before failing.

If Chrome or Chromium is already installed on the host, point at it directly instead of downloading:

```bash
FERRIDRIVER_BROWSERS_PATH=/path/to/cache ferridriver test
# or per launch:
ferridriver test --executable-path /usr/bin/chromium
```

## Browsers

### `Chromium not found` / `Failed to launch browser`

Ferridriver searches `FERRIDRIVER_BROWSERS_PATH`, then the platform cache (`~/.cache/ferridriver/` on Linux, `~/Library/Caches/ferridriver/` on macOS, `%LOCALAPPDATA%/ferridriver/` on Windows), then system Chromium.

Install the browser (and Linux shared libraries when needed):

```bash
ferridriver install chromium
# Linux CI / minimal containers:
ferridriver install --with-deps chromium
```

### Linux: Chromium crashes with `SUID sandbox`

Either install Linux system dependencies with `ferridriver install --with-deps chromium` or disable the Chromium sandbox inside unprivileged containers:

```toml title="ferridriver.toml"
[test.browser]
args = ["--no-sandbox", "--disable-setuid-sandbox"]
```

### `Playwright WebKit binary not found`

Download WebKit straight into the Ferridriver cache:

```bash
ferridriver install --with-deps webkit
```

You can also point `FERRIDRIVER_WEBKIT` at an existing Playwright WebKit directory; Ferridriver checks `FERRIDRIVER_WEBKIT`, the Playwright cache (`~/.cache/ms-playwright/webkit-*` / `~/Library/Caches/ms-playwright/webkit-*`), and its own cache.

### Firefox not found

Install Firefox into Ferridriver's cache:

```bash
ferridriver install --with-deps firefox
```

That is Playwright's build, the one `browser = "firefox"` launches. To use the Firefox installed on the machine instead, set `channel = "moz-firefox"`, or `backend = "bidi"` with an `executablePath`: a stock Firefox does not speak Juggler, and a launch that expects it times out.

## Tests & assertions

### Tests flake at `--workers 8` but pass at `--workers 4`

You have a hidden shared-state dependency (a database row, shared user account, fixed port, or shared auth token). Isolate the resource or serialize the conflicting tests with `lock` instead of lowering workers globally.

Bisect by tag or grep:

```bash
ferridriver test --workers 8 --tag @db
ferridriver bdd --workers 8 --tags 'not @db'
```

### `Timeout: element not actionable`

The element matched the selector but was not visible, stable, enabled, or unobstructed before the timeout elapsed. Common causes:

- **Covered by a modal or overlay:** dismiss the overlay first.
- **Populated after an async request:** wait on visibility with an explicit timeout before interacting:

```rust
expect(page.locator("#menu")).timeout(10_000).to_be_visible().await?;
```

- **Inside an iframe:** target it through `page.frame_locator("iframe").locator(...)`.

### `StrictModeViolation: locator resolved to N elements`

Locators are strict by default. Narrow the selector, filter by text/role, or pick a specific match:

```rust
page.locator(".btn").first().click().await?;
page.locator(".btn").nth(1).click().await?;
page.locator(".btn:visible").click().await?;
```

### `to_have_text` fails when the text looks identical

Whitespace differences. Use `to_contain_text` for substring checks or trim/normalize expected strings:

```rust
let expected = std::fs::read_to_string("tests/welcome.txt")?;
expect(page.locator("h1")).to_have_text(expected.trim()).await?;
```

### Assertion times out at 5,000 ms

`expectTimeout` defaults to `5000` ms. Override it on a single assertion with `.timeout(ms)` (chained *before* the matcher):

```rust
expect(page.locator("#report")).timeout(30_000).to_be_visible().await?;
```

Or raise the project default in `ferridriver.toml`:

```toml title="ferridriver.toml"
[test.expect]
timeout = 10000
```

## MCP server & scripting sandbox

### Claude Desktop / Cursor cannot find `ferridriver`

Desktop GUI clients launch MCP servers with a minimal `PATH` that omits `~/.ferridriver/bin` and `~/.cargo/bin`. Configure the absolute path:

```json title="mcp.json"
{
  "mcpServers": {
    "ferridriver": {
      "command": "/Users/you/.ferridriver/bin/ferridriver",
      "args": ["mcp"]
    }
  }
}
```

### Script permission or missing Node builtin error

Ferridriver's embedded QuickJS runtime resolves and compiles module graphs with Oxc (`ferrijs-bundle`) and provides a curated Node-compatible subset (`fs`, `fetch`, `child_process`, `Buffer`, `TextEncoder`/`TextDecoder`, `require.resolve`). See [Scripting sandbox](/scripting/sandbox) for the exact boundaries:

- **Absent server/low-level Node modules:** `node:http`, `node:https`, `node:net`, `node:tls`, `node:cluster`, `node:worker_threads`, `node:vm`, and `process.exit` are intentionally absent. Use `fetch` / `request` for HTTP, or run external tools via `child_process` / extension `commands`.
- **Blocked external command or network host:** Extension tools enforce default-deny `allow.commands` and optional `allow.net` ceilings, and `child_process` checks `[scripting.permissions] run`. Grant the command or host explicitly in `ferridriver.toml`.
- **`fs` callbacks:** Callback-style `fs.readFile(path, cb)` is not implemented — use `await fs.promises.readFile(...)` or `fs.readFileSync(...)`.

### `process.env` is empty

By design, scripts see `{}` unless variables are explicitly allow-listed in `ferridriver.toml`:

```toml title="ferridriver.toml"
[scripting]
allowEnv = ["HOME", "TZ", "DATABASE_URL"]
# Or allow all variables in trusted suites:
# allowEnv = ["*"]
```

### MCP element refs (`[ref=eN]`) click the wrong element

Refs belong to the most recent `snapshot`. After navigation, `page(select)`, or a DOM-mutating `run_script`, take a new `snapshot` before clicking by ref. Inside `run_script`, prefer Playwright locators (`page.getByRole`, `page.getByText`) that re-query the live DOM.

## CI & performance

### CI runs much slower than local

Cache `~/.cache/ferridriver` between runs and install the prebuilt binary with `install.sh` instead of compiling from source. See [CI on GitHub Actions](/recipes/ci-github-actions).

### Tests pass locally, fail in CI

- **CPU contention:** Cap workers and raise timeouts in a CI profile (`ferridriver test --profile ci` or `ferridriver rust-test --profile ci`):

```toml title="ferridriver.toml"
[test.profiles.ci]
timeout = 60000
expectTimeout = 10000
workers = 2
```

- **Missing system fonts:** Install Liberation, DejaVu, or Noto fonts in Linux CI containers so visual snapshots and layout metrics match.
- **Headless detection:** Run locally with `--headed` vs `--headless` to verify whether the target site serves different markup.

### Too many workers slow the suite down

Each worker maintains its own browser connection and contexts; past your machine's physical core and memory budget, extra Chromium renderers thrash CPU and RAM. Leave `workers` unset (defaults to half of logical cores) or benchmark `2`, `4`, and `6` workers on your CI runner size.

### Slow Rust release builds while developing

Use the `release-fast` Cargo profile (thin LTO + 16 codegen units) instead of full LTO:

```bash
cargo build --profile release-fast
```
