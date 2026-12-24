# ferridriver-test

[![crates.io](https://img.shields.io/crates/v/ferridriver-test.svg?logo=rust&color=c97b4a)](https://crates.io/crates/ferridriver-test)
[![docs.rs](https://img.shields.io/docsrs/ferridriver-test?logo=docs.rs&color=c97b4a)](https://docs.rs/ferridriver-test)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-c97b4a.svg)](https://github.com/salamaashoush/ferridriver)

Playwright-compatible E2E test runner for Rust. Parallel workers, DAG-resolved
fixtures, hooks, retries with flaky detection, auto-retrying assertions,
in-process web app hosting (`AppServer` / `Harness`), text and pixel-diff
snapshots, Playwright-compatible traces, and a wide set of reporters.

## Quick start

```rust
use ferridriver_test::prelude::*;

#[ferritest]
async fn loads_homepage(page: &Page) -> ferridriver_test::Result<()> {
    page.goto("https://example.com").await?;
    expect(page).to_have_title("Example Domain").await?;
    expect(page.get_by_role("heading")).to_have_text("Example Domain").await?;
    Ok(())
}

#[ferritest(retries = 2, tag = "smoke", timeout = "30s")]
async fn login_flow(page: &Page, request: &HttpClient) -> ferridriver_test::Result<()> {
    let seed = request.post("/api/seed").await?;
    expect(&seed).to_be_ok()?;

    page.goto("/login").await?;
    page.locator("#email").fill("user@example.com").await?;
    page.locator("button[type=submit]").click().await?;
    expect(page).to_have_url("/dashboard").await?;
    Ok(())
}
```

Harness:

```rust
// tests/e2e.rs
mod homepage;
mod login;
ferridriver_test::main!();
```

Or boot an in-process Rust web app (Axum, Actix-web, Hyper, Loco, etc.) before
running tests with `Harness` and `AppServer`:

```rust
ferridriver_test::main!(|harness| async move {
    let server = AppServer::spawn_tcp(|listener, shutdown| async move {
        axum::serve(listener, my_app::router())
            .with_graceful_shutdown(shutdown)
            .await
    })
    .await?;

    let code = harness
        .base_url(server.base_url())
        .fixture("api_token", "secret-token".to_string())
        .run()
        .await;

    server.shutdown().await;
    Ok::<_, TestFailure>(code)
});
```

```toml
# Cargo.toml
[[test]]
name = "e2e"
harness = false

[dev-dependencies]
ferridriver-test = "0.8"
tokio = { version = "1", features = ["rt-multi-thread"] }
```

Run with standard `cargo test` commands (libtest-compatible positional filters,
`--exact`, `--ignored`, `--include-ignored`, and `--list --format terse` are
all supported):

```bash
cargo test --test e2e
cargo test --test e2e login_flow
cargo test --test e2e -- --headed --backend webkit -j 1
```

## Cargo feature flags

`ferridriver-test` keeps its **default feature set lean** so Rust test binaries
compile quickly without pulling in optional interactive UI or profiling stacks:

- `default` — lean E2E runner: parallel workers, fixtures, hooks, auto-retrying
  `expect`, `AppServer` / `Harness`, traces, snapshots, and all standard
  reporters (no `ratatui`, `crossterm`, `notify`, `axum`, or embedded viewer).
- `watch-ui` — interactive terminal watch UI (`ratatui`, `crossterm`, `notify`).
- `ui-server` — embedded Playwright UI-mode server (`ferridriver-viewer`, `axum`, `notify`).
- `full` — enables both `watch-ui` and `ui-server`.
- `profiling` — Chrome trace export via `tracing-chrome`.
- `tokio-console` — `tokio-console` instrumentation.

```toml
[dev-dependencies]
# Lean default for fast Rust E2E builds:
ferridriver-test = "0.8"

# Or opt into every optional feature:
# ferridriver-test = { version = "0.8", features = ["full"] }
```

## `#[ferritest]` attributes & return types

Test bodies may omit the return type (implicit `?` against `TestFailure`), or
return any type implementing `IntoTestResult` — `()`,
`ferridriver_test::Result<()>`, `anyhow::Result<()>`, or
`Result<(), Box<dyn std::error::Error>>`. Standard `#[ignore]`,
`#[ignore = "reason"]`, `#[should_panic]`, and
`#[should_panic(expected = "...")]` attributes work out of the box.

```
retries = N              # per-test retry count
timeout = "30s"          # per-test timeout — duration string ("500ms", "30s", "5m")
tag = "smoke"            # tag for --tag filtering (repeatable)
lock = "db"              # named mutex across tests; `serial` is shorthand for lock = "serial"
skip                     # unconditional skip
skip = "firefox"         # conditional skip: a browser, platform, "ci", "env:NAME", ...;
                         # "!" negates, "+" joins, anything unknown does not compile
skip = "firefox | flaky" # condition | reason
slow                     # 3x default timeout
slow = "ci"              # conditional slow
fixme                    # known broken (skipped, but reported separately from skip)
fixme = "webkit"         # conditional fixme
fail                     # expect failure: pass iff the body fails
fail = "linux"           # conditional expect-failure
only                     # isolate one test (--forbid-only catches strays in CI)
info = "JIRA-123"        # arbitrary metadata, attached to the test result
viewport = "1280x720"    # structured context overrides (locale, color_scheme, is_mobile, ...)
use_options = r#"{ ... }"# JSON overrides for launch / context options
```

## Parameterized tests

```rust
#[ferritest_each(data = [
    ("https://example.com",   "Example Domain"),
    ("https://rust-lang.org", "Rust Programming Language"),
], names = ["example", "rust-lang"])]
async fn title_check(page: &Page, url: &str, title: &str) -> ferridriver_test::Result<()> {
    page.goto(url).await?;
    expect(page).to_contain_title(title).await?;
    Ok(())
}
```

Generates one test per row, named `title_check (example)`, etc. (or
`title_check (<row values>)` when `names` is omitted).

## Built-in fixtures

| Name        | Scope  | Parameter type                         |
|-------------|--------|----------------------------------------|
| `browser`   | Worker | `&Browser` or `Arc<Browser>`           |
| `context`   | Test   | `&BrowserContext` or `Arc<BrowserContext>` |
| `page`      | Test   | `&Page` or `Arc<Page>`                 |
| `request`   | Test   | `&HttpClient` or `Arc<HttpClient>`     |
| `test_info` | Test   | `&TestInfo` or `Arc<TestInfo>`         |

Resolution walks **Global → Worker → Test**. Workers reuse the browser; each
test gets a fresh context, page, and `request` client (with `baseURL` resolved
from config, `Harness::base_url`, or an optional user-defined `base_url`
fixture). Register custom fixtures with `#[fixture(scope = "...")]` — returning
either an infallible `T` / `Fixture<T>` or `Result<T, E>` /
`Result<Fixture<T>, E>`. Parameters inject dependencies by name (or via
`#[from("fixture_name")]`); the DAG and scopes are validated at startup.

## Errors and steps

`?` accepts any `std::error::Error` in tests, hooks, and fixtures. Browser
errors keep their Playwright class name, assertion failures their diff.
`Context` adds an explanation (`.context("cart total")?`, also on `Option`),
and `TestFailure::msg("...")` builds a failure from text. Wrap logical actions
in `step("title", || async { ... }).await?` to record nested steps in reporters
and traces.

## Hooks

```rust
#[before_all]   async fn setup(ctx: TestContext) { ... }       // once per suite per worker
#[after_all]    async fn teardown(ctx: TestContext) { ... }    // once per suite per worker (runs on failure)
#[before_each]  async fn auth(context: &BrowserContext) { ... } // before every test
#[after_each]   async fn dump(test_info: &TestInfo) { ... }    // after every test, even on failure
```

Hooks declared in a parent module (or crate root) apply to nested child suite
modules automatically (outer-to-inner for `before_*`, inner-to-outer for
`after_*`).

## Expect matchers

`expect(...)` accepts both owned and borrowed subjects (`expect(page.locator("#out"))`,
`expect(page)`, `expect(&resp)`). All web-first matchers support `.not()`,
`.timeout(2_000)` / `.with_timeout(Duration)`, `.with_message(&str)`, and
`.soft()`, auto-retrying on the Playwright polling schedule
`[100, 250, 500, 1000, ...]` ms up to `expect_timeout` (default 5000 ms).

- **Page (4):** `to_have_title`, `to_contain_title`, `to_have_url`, `to_contain_url`.
- **Locator — visibility / state (10):** `to_be_visible`, `to_be_hidden`,
  `to_be_enabled`, `to_be_disabled`, `to_be_checked`, `to_be_editable`,
  `to_be_attached`, `to_be_empty`, `to_be_focused`, `to_be_in_viewport`.
- **Locator — text / value (6):** `to_have_text`, `to_contain_text`,
  `to_have_value`, `to_have_values`, `to_have_texts`, `to_contain_texts`.
- **Locator — attributes (9):** `to_have_attribute`, `to_have_class`,
  `to_contain_class`, `to_have_css`, `to_have_id`, `to_have_role`,
  `to_have_accessible_name`, `to_have_accessible_description`,
  `to_have_accessible_error_message`.
- **Locator — other (5):** `to_have_js_property`, `to_have_count`,
  `to_match_snapshot`, `to_have_screenshot`, `to_match_aria_snapshot`.
- **API response (3):** `to_be_ok`, `to_have_status`, `to_have_header`.
- **Poll (`expect_poll(f)`):** `to_equal`, `to_satisfy`,
  `to_be_greater_than[_or_equal]`, `to_be_less_than[_or_equal]`, with
  `.not()`, `.with_timeout()`, `.with_message()`, `.with_intervals()`.
- **Retry a block:** `to_pass`, `to_pass_with_options`.

Text expectations take a string or a `regex::Regex`, the same `StringOrRegex`
locators use.

## Reporters

Built-in reporter names (set via `--reporter NAME[,NAME]` or
`[[test.reporter]] name = "..."` in `ferridriver.toml`):

`terminal`, `list`, `line`, `progress`, `dot`, `json`, `junit`, `html`, `blob`,
`allure`, `github`, `markdown`, `tap`, `teamcity`, `ctrf`, `rerun`, `messages`
/ `ndjson` (Cucumber Messages), `usage`, `cucumber-json`, `empty`.

Multiple reporters can run simultaneously — events fan out via a broadcast bus.

## CLI flags (after `--`)

Parsed by `parse_cli_args` for `#[ferritest]` harnesses (supports both
libtest/nextest flags and ferridriver runner flags, plus `=`-separated values):

```
[FILTER...]              Run tests matching substring filter(s)
--exact                  Match filters against exact test names
--skip <FILTER>          Skip tests matching FILTER (repeatable)
--list                   List tests without running
--format <FMT>           Listing format: pretty, terse, json
--ignored                Run (or list) only ignored/skipped tests
--include-ignored        Run both normal and ignored tests
--headed                 Run browser in a visible window
--headless               Run browser without a visible window (default)
--browser <NAME>         chromium | firefox | webkit | safari
--backend <NAME>         cdp-pipe | cdp-ws | webkit | bidi
--base-url <URL>         Base URL for page.goto() and request fixtures
-c, --config <PATH>      Path to ferridriver.toml
-j, --workers <N|P%>     Parallel workers (also --test-threads <N>)
--reporter <LIST>        Reporters (comma-separated or repeatable)
--retries <N>            Retry failed tests
--timeout <MS>           Per-test timeout
--global-timeout <MS>    Whole-run timeout
-g, --grep <PATTERN>     Filter by test name (regex)
-G, --grep-invert <PAT>  Exclude tests matching regex
--tag <NAME>             Filter by tag
--project <NAME>         Filter by project (repeatable)
--shard <X/N>            Run shard X of N
--shuffle [SEED]         Randomize execution order
-u, --update-snapshots   Update snapshot files
--ignore-snapshots       Skip snapshot comparisons
--last-failed            Re-run only previously failed tests
--forbid-only            Fail if any #[ferritest(only)] is present
-x, --max-failures <N>   Stop after N failures
--repeat-each <N>        Run each test N times
--trace <MODE>           Trace mode (off, on, retain-on-failure, on-first-retry)
--video <MODE>           Video mode (off, on, retain-on-failure, on-first-retry)
--debug [start|fail]     Pause test execution for debugging
```

## Architecture

The `TestRunner::run()` pipeline is the single execution path for
`#[ferritest]`, `#[ferritest_each]`, BDD scenarios (via `ferridriver-bdd`),
and TypeScript specs:

```
TestPlan
  └── filter (shard, grep, tag, only, last-failed, forbid-only)
  └── validate fixture DAG
  └── initialize Global fixture pool (shared across all workers)
  └── Dispatcher (MPMC work-stealing channel)
        ├── Worker 0   Browser
        ├── Worker 1   Browser
        └── ...        (concurrent launch via tokio::join!)
  └── collect results (retry failed tests via re-enqueue)
  └── teardown Global fixtures (LIFO)
  └── exit code
```

Workers launch browsers concurrently (not serially) — overlapping launches
save 80–100 ms per extra worker on warm machines.

## License

MIT OR Apache-2.0
