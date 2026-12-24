---
title: Rust tests
description: "Write browser E2E tests in native Rust with #[ferritest], dependency-injected fixtures, auto-retrying assertions, cargo test, and ferridriver rust-test."
---

# Rust tests

Write end-to-end tests in Rust with `#[ferritest]`, generate a test harness with `ferridriver_test::main!()`, and run them with `cargo test` or `ferridriver rust-test`. A complete runnable example — including an in-process Axum server and JSON API tests — lives at `examples/rust-e2e` in the repository.

Building a web app in Axum, Actix-web, Loco, Ferro, Leptos, Dioxus, or HTMX? See [Testing Rust Web Apps](/test-runner/frameworks) for copy-paste guides. Prefer writing Playwright-style TypeScript specs? See [TypeScript & JS specs](/test-runner/typescript).

## Project layout

Scaffold a Rust E2E suite in an existing Cargo project with:

```bash
ferridriver init --rust
```

Or add the harness manually:

```text
my-project/
├── Cargo.toml
├── ferridriver.toml         # optional, auto-discovered
└── tests/
    ├── e2e.rs               # main!() — one per test binary
    ├── homepage.rs
    └── login.rs
```

## Harness

```rust title="tests/e2e.rs"
mod homepage;
mod login;
ferridriver_test::main!();
```

Or pass a closure to `main!(|harness| ...)` to serve your app in process (`AppServer::spawn_tcp` / `AppServer::spawn_std_tcp`) and seed global fixtures. `serve` starts the server only when there are tests to run, so listing them (`--list`, `cargo nextest`) starts nothing, makes its URL the run's `base_url`, and stops it afterwards. A server that exits while tests run is reported as an error of the run, with the reason:

```rust title="tests/e2e.rs"
use ferridriver_test::prelude::*;

mod homepage;
mod login;

ferridriver_test::main!(|harness| {
    harness
        .serve(|| AppServer::spawn_tcp(|listener, shutdown| async move {
            axum::serve(listener, my_app::router(my_app::AppState::default()))
                .with_graceful_shutdown(shutdown)
                .await
        }))
        .fixture("api_token", "test-secret".to_string())
        .run()
});
```

```toml title="Cargo.toml"
[[test]]
name = "e2e"
harness = false

[dev-dependencies]
ferridriver-test = "0.9"
tokio = { version = "1", features = ["rt-multi-thread"] }
```

Without `harness = false` Cargo's own harness would run the file and find nothing in it, so the binary then fails with one test, `harness_is_not_disabled`, that shows this fix.

:::info Lean default features on `ferridriver-test`
`ferridriver-test` ships with `default = []` so your Cargo test binaries compile fast without pulling in TUI or web server crates. Compiled `main!()` harness binaries do not accept `--watch` or `--ui` directly — run `ferridriver rust-test --watch` or `ferridriver rust-test --ui` instead, which works out of the box with default features because the CLI hosts the watch/UI server and streams events from the test binary over a local socket. Optional features (`watch-ui`, `ui-server`, and `full`) are only needed when driving `TestRunner::run_watch` or `TestRunner::run_ui` programmatically, and `ui-server` is also required when using `[[test.webServer]] staticDir`.
:::

## Tests, return types, and fixture parameters

`#[ferritest]` functions declare what they need as parameters: `&T` or `Arc<T>` parameters resolve the fixture named after the parameter (or override the name with `#[from("fixture_name")]`), and a `TestContext` parameter gives dynamic access (`ctx.get::<T>("name")`).

Bodies can omit a return type (implicit `?` against `TestFailure`) or declare any explicit return type implementing `IntoTestResult` — including `()`, `ferridriver_test::Result<()>`, `anyhow::Result<()>`, or `Result<(), Box<dyn std::error::Error>>`:

```rust title="tests/homepage.rs"
use ferridriver_test::prelude::*;

#[ferritest]
async fn loads_homepage(page: &Page) -> ferridriver_test::Result<()> {
    page.goto("https://example.com").await?;
    expect(page).to_have_title("Example Domain").await?;
    expect(page.get_by_role("heading")).to_have_text("Example Domain").await?;
    Ok(())
}

#[ferritest(retries = 2, tag = "smoke")]
async fn login_flow(page: &Page, request: &HttpClient) -> ferridriver_test::Result<()> {
    let seed = request.post("/api/seed").await?;
    expect(&seed).to_be_ok()?;

    step("submit credentials", async {
        page.goto("/login").await?;
        page.locator("#email").fill("user@example.com").await?;
        page.locator("button[type=submit]").click().await?;
        Ok(())
    })
    .await?;

    expect(page).to_have_url("/dashboard").await?;
    Ok(())
}
```

:::info Using `anyhow::Result<()>` with `step()`
`anyhow::Result<()>` works directly with `FerriError`, `AssertionFailure`, and any `std::error::Error`. Because `step()` returns `Result<T, TestFailure>` and `TestFailure` intentionally does not implement `std::error::Error`, either return `ferridriver_test::Result<()>` (as above) or convert `step()` errors with `.map_err(|e| anyhow::anyhow!("{e}"))?` inside an `anyhow::Result<()>` body.
:::

Built-in fixtures:

| Parameter | Type | Scope |
|---|---|---|
| `page` | `&Page` | Test — fresh page per test |
| `context` | `&BrowserContext` | Test |
| `request` | `&HttpClient` / `Arc<HttpClient>` | Test — picks up `baseURL` or a custom `base_url` fixture |
| `test_info` | `&TestInfo` / `Arc<TestInfo>` | Test — retry index, output dir, attachments |
| `browser` | `&Browser` / `Arc<Browser>` | Worker — shared across the worker's tests |

Plain `assert!` / `assert_eq!` / panics are caught and reported as that test's failure, with the panic's backtrace attached. Standard Rust `#[ignore]`, `#[ignore = "reason"]`, `#[should_panic]`, and `#[should_panic(expected = "...")]` attributes work on `#[ferritest]` and `#[ferritest_each]` functions:

```rust title="tests/annotations.rs"
#[ferritest]
#[ignore = "requires staging credentials"]
async fn staging_oauth(page: &Page) -> ferridriver_test::Result<()> {
    page.goto("https://staging.example.com/oauth").await?;
    Ok(())
}

#[ferritest]
#[should_panic(expected = "invalid role")]
async fn panics_on_invalid_state() {
    panic!("invalid role");
}
```

## Driving the browser

Every option-taking operation is a deferred action: await it directly for defaults, or chain option setters first — no `None` arguments, no option structs at call sites. Timeouts accept untyped millisecond literals (`2_000`) or a `Duration`:

```rust
page.goto("/orders").wait_until(LoadState::NetworkIdle).timeout(10_000).await?;
page.get_by_role("button").name("Save").click().await?;
locator.click().button(MouseButton::Right).position((8, 8)).await?;
page.wait_for_url("**/dashboard").timeout(5_000).await?;
let png = page.screenshot().full_page(true).await?;

// Typed evaluate: serde on both sides.
let count: u32 = page.evaluate("() => document.images.length").await?;
let ok: bool = page.evaluate("sel => !!document.querySelector(sel)").arg("#app").await?;
page.evaluate::<()>("() => window.scrollTo(0, 0)").await?;

// A route answers with what it calls on the request, or from an async closure.
page.route("**/api/status", |route| route.fulfill().json(&json!({ "ok": true }))).await?;
page.route("**/api/slow", |route| async move {
    tokio::time::sleep(Duration::from_secs(1)).await;
    route.abort().reason(AbortReason::TimedOut).await
})
.await?;

// Event waits arm before the action runs — no subscribe race.
let (download, ()) = page.expect_download(|| page.click("#export")).await?;

// Listeners and waits name an event by type and get what it carries.
page.on(event::Console, |message| println!("{}", message.text()));
let saved = page
    .wait_for_event(event::Response)
    .matching(|response| response.status() == 201)
    .timeout(5_000);
page.click("#save").await?;
let saved = saved.await?;

// The page calls this with its arguments as a tuple.
page.expose_function("add", |(a, b): (f64, f64)| async move { Ok::<_, FerriError>(a + b) })
    .await?;
```

## Custom fixtures

`#[fixture]` registers a scoped, dependency-injected fixture. Fixtures can be infallible (`-> T` or `-> Fixture<T>`) or fallible (`-> Result<T, E>` or `-> Result<Fixture<T>, E>`), with optional cleanup via `.on_teardown(...)` or `.on_teardown_result(...)`:

```rust title="tests/fixtures.rs"
#[fixture(scope = "worker")]
async fn db() -> ferridriver_test::Result<Fixture<DbHandle>> {
    let db = DbHandle::connect().await?;
    Ok(Fixture::new(db).on_teardown(|db| async move { db.drop_schema().await; }))
}

#[fixture(scope = "test")]
fn seeded_users() -> Vec<String> {
    vec!["alice".into(), "bob".into()]
}

#[ferritest]
async fn lists_users(page: &Page, db: &DbHandle, seeded_users: &[String]) {
    /* ... */
}
```

See [Fixtures and hooks](/test-runner/fixtures-and-hooks) for global fixtures, `#[from("name")]` aliases, overridable `base_url`, and parent-module hook inheritance.

## Running tests

```bash
cargo test --test e2e
cargo test --test e2e login_flow
cargo test --test e2e -- --headed --backend webkit -j 1
cargo test --test e2e -- -g smoke --retries 2
ferridriver rust-test --test e2e --headed --grep smoke
ferridriver rust-test --test e2e --ui
```

Tests run headless by default; pass `--headed` to watch them in a window. The harness understands standard libtest flags (`[FILTER...]`, `--exact`, `--skip`, `--ignored`, `--include-ignored`, `--list --format terse`, `--test-threads`), so `cargo test --test e2e my_test` works out of the box.

`ferridriver rust-test` wraps `cargo test` / `cargo nextest` and forwards runner flags (`--headed`, `--backend`, `--workers`, `--grep`, `--tag`, `--retries`, `--watch`, `--ui`, `--debug`) to harness binaries via `FERRITEST_*` environment variables.

:::tip Live debugging with `--debug`
Pass `ferridriver rust-test --test e2e --debug` (or `--debug=fail`) to pause the test in place and publish its live browser as a [named session](/scripting/named-sessions) so you can step through actions or inspect DOM state interactively. Using `--debug` or `--debug=fail` in a Rust test harness requires adding `ferridriver-script` to `[dev-dependencies]` and linking it in your test file with `use ferridriver_script as _;`.
:::

### cargo nextest

`cargo nextest run` works on `main!()` and `bdd_main!()` binaries: each
test, or scenario, is listed under its own name and gets a process of its
own. That changes what tests share:

- A serial suite (`#[ferritest_suite(mode = "serial")]`, or a feature
  tagged `@serial`) is one entry, `checkout_flow (serial)`, and runs whole
  in one process. Filter by the suite's name, not by a test inside it.
- Every process launches its own browser and sets up its own `worker` and
  `global` fixtures and `#[before_all]` hooks. A suite that is mostly
  short tests on one browser finishes sooner under `cargo test`.
- `lock` and `serial` hold across the processes, through lock files in
  `.ferridriver/locks`.
- A test whose `skip` or `fixme` applies to the configured browser is
  listed as ignored; `--run-ignored all` runs it.
- A `[[test.webServer]]` would be started once per test. Start the server
  outside the run (a nextest setup script) with `reuseExistingServer`, or
  use `harness.serve`, where every process gets a port of its own.
- Reporters that write one file, and `--last-failed`, cover one process.
  Use nextest's own JUnit output.

## `#[ferritest]` attributes

```text
retries = N             # per-test retry count
timeout = "30s"         # per-test timeout — "500ms", "30s", "5m", ...
tag     = "smoke"       # tag for --tag filtering (repeatable)
lock    = "db"          # named mutex across tests (`serial` = lock = "serial")

skip                    # unconditional skip
skip    = "firefox"     # conditional, see below
skip    = "firefox | flaky on Firefox"  # condition | reason
slow                    # 3x default timeout
slow    = "ci"          # conditional slow
fixme                   # known broken (skipped, reported separately)
fixme   = "webkit"      # conditional fixme
fail                    # expected failure (pass iff body fails)
fail    = "linux"       # conditional expected failure
only                    # isolate one test (--forbid-only catches strays in CI)
info    = "JIRA-123"    # arbitrary metadata
```

A condition is a browser (`chromium`, `firefox`, `webkit`, `safari`, `ladybird`, `lightpanda`), a channel (`msedge`, `chrome-beta`, `chrome-canary`), a platform (`linux`, `macos`, `windows`), `headed` or `headless`, a context option (`mobile`, `touch`, `dark`, `light`, `offline`, `bypass-csp`), `ci`, `debug`, or `env:NAME` for a variable that is set. `!` negates and `+` joins: `skip = "webkit+!macos"`. Any other text does not compile, so a reason alone (`skip = "flaky on CI"`) is an error; write `skip = "ci | flaky on CI"`, or `#[ignore = "flaky on CI"]` to skip always.

Context overrides use structured keys (Playwright's `test.use`):

```text
viewport = "390x844"    locale = "de-DE"       color_scheme = "dark"
timezone_id = "..."     user_agent = "..."     device_scale_factor = 2.0
is_mobile  has_touch  offline  java_script_enabled = false  bypass_csp
accept_downloads  ignore_https_errors  base_url = "..."
use_options = r#"{...}"#   # raw-JSON escape hatch for the rest
```

### Options for a whole suite

`#[ferritest_suite]` takes the same arguments, for every test in the module and in the modules inside it, next to `mode = "serial"`. Tags, locks and conditions add up; a `timeout`, `retries` or context override closer to the test wins:

```rust title="tests/checkout.rs"
#[ferritest_suite(mode = "serial", viewport = "390x844", is_mobile, tag = "mobile", timeout = "60s")]
mod mobile_checkout {
    use ferridriver_test::prelude::*;

    #[ferritest]
    async fn opens_the_cart(page: &Page) -> ferridriver_test::Result<()> {
        page.goto("/cart").await?;
        Ok(())
    }
}
```

## Parameterized tests

```rust title="tests/titles.rs"
#[ferritest_each(data = [
    "example.com"   => ("https://example.com",   "Example Domain"),
    "rust-lang.org" => ("https://rust-lang.org", "Rust Programming Language"),
])]
async fn title_check(page: &Page, url: &str, title: &str) -> ferridriver_test::Result<()> {
    page.goto(url).await?;
    expect(page).to_contain_title(title).await?;
    Ok(())
}
```

`#[ferritest_each]` generates one test per row, named by the text before `=>`, or by the row's values without one (a separate `names = [...]` list also works). Fixture parameters come first; the remaining parameters receive the tuple elements. Every `#[ferritest]` attribute (plus `#[ignore]` and `#[should_panic]`) applies to all generated rows.
