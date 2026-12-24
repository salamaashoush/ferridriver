# Writing E2E tests in Rust

ferridriver's test runner is not just a backend for the BDD and TypeScript
surfaces — it is a first-class Rust E2E framework. This guide covers the
authoring surface: harness setup, in-process servers (`AppServer` / `Harness`),
tests, fixtures, hooks, assertions, and runtime options.

## Harness setup

Tests live in a normal integration-test binary that replaces libtest with
the ferridriver runner. Scaffold one automatically with `ferridriver init --rust`,
or add it to `Cargo.toml`:

```toml
[dev-dependencies]
ferridriver-test = "0.9"
tokio = { version = "1", features = ["rt-multi-thread"] }

[[test]]
name = "e2e"
harness = false
```

Without `harness = false` the binary fails with one test,
`harness_is_not_disabled`, which says so.

In `tests/e2e.rs`:

```rust
use ferridriver_test::prelude::*;

#[ferritest]
async fn loads_home_page(page: &Page) -> ferridriver_test::Result<()> {
    page.goto("https://example.com").await?;
    expect(page).to_have_title("Example Domain").await?;
    expect(page.get_by_role("heading")).to_have_text("Example Domain").await?;
    Ok(())
}

ferridriver_test::main!();
```

`main!()` expands to a `main` that reads `ferridriver.toml` (auto-discovered
walking up from the working directory), applies CLI flags, discovers every
`#[ferritest]` in the binary, and runs them through the parallel worker pool.
`main!(|harness| ...)` lets you serve an in-process `AppServer`, set
`base_url`, and seed global fixtures before running tests.
A complete runnable example — including a full-stack in-process Axum SSR + JSON
API Todo app — lives at `examples/rust-e2e`.

Run it like any Cargo integration test. The harness understands standard
libtest positional filters, `--exact`, `--skip`, `--ignored`,
`--include-ignored`, and `--list --format terse`, plus ferridriver runner flags
after `--`:

```sh
cargo test --test e2e                                  # all tests
cargo test --test e2e loads_home_page                  # filter by name
cargo test --test e2e -- --headed --backend webkit     # runner flags
cargo test --test e2e -- --grep login --workers 4
```

Or through the CLI, which forwards the common flags as `FERRITEST_*`
environment variables so they reach harness binaries even when other test
binaries run in the same invocation:

```sh
ferridriver rust-test --test e2e --headed --backend cdp-pipe --grep login
```

## cargo nextest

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

## Tests, return types, and fixture parameters

Tests run in the order they are written: a file's tests by source position,
the rows of a `#[ferritest_each]` in row order, hooks of one kind in
declaration order.

`#[ferritest]` functions declare what they need as parameters:

- `name: &T` (idiomatic default) or `name: Arc<T>` — resolves the fixture named
  `name` (built-in or custom) and injects it. `&[T]` borrows from a fixture
  returning `Vec<T>`, and `&str` from one returning `String`. Override the fixture name with
  `#[from("fixture_name")]` when you want a different local variable name.
- `ctx: TestContext` — dynamic access to any fixture plus runner services.

Built-in fixtures:

| Parameter | Type | Scope |
|---|---|---|
| `page` | `&Page` | test — fresh page per test |
| `context` | `&BrowserContext` | test |
| `request` | `&HttpClient` / `Arc<HttpClient>` | test — pre-configured with `baseURL` or a custom `base_url` fixture |
| `test_info` | `&TestInfo` / `Arc<TestInfo>` | test — retry index, output dir, attachments |
| `browser` | `&Browser` / `Arc<Browser>` | worker — shared across the worker's tests |

Test bodies may omit a return type (implicit `?` against `TestFailure`) or
declare any return type implementing `IntoTestResult` (`()`,
`ferridriver_test::Result<()>`, `anyhow::Result<()>`,
`Result<(), Box<dyn std::error::Error>>`):

```rust
#[ferritest]
async fn checkout(page: &Page, request: &HttpClient) -> ferridriver_test::Result<()> {
    let seed = request.post("/api/seed").await?;
    expect(&seed).to_be_ok()?;
    page.goto("/checkout").await?;
    Ok(())
}
```

`TestContext` offers the same via getters (`ctx.page().await?`,
`ctx.request().await?`, `ctx.get::<T>("name").await?`) when a test needs
conditional or late resolution.

### Attribute arguments and standard Rust attributes

Standard Rust `#[ignore]`, `#[ignore = "reason"]`, `#[should_panic]`, and
`#[should_panic(expected = "...")]` attributes work on both `#[ferritest]` and
`#[ferritest_each]`:

```rust
#[ferritest(
    retries = 2,               // per-test retry override
    timeout = "30s",           // "30s" or "5000ms"
    tag = "smoke",             // repeatable
    lock = "db",               // named mutex (`serial` is shorthand for lock = "serial")
    skip = "webkit | flaky compositor", // condition | reason
    slow,                      // 3x timeout (also: slow = "ci")
    fixme, fail, only,         // Playwright annotations
    info = "issue:PROJ-123",   // structured metadata
)]
async fn checkout(page: &Page) { /* ... */ }
```

Context overrides per test (Playwright's `test.use`), as structured keys:

```rust
#[ferritest(viewport = "390x844", is_mobile, has_touch, locale = "de-DE",
            color_scheme = "dark", timezone_id = "Europe/Berlin")]
async fn mobile_dark(page: &Page) -> ferridriver_test::Result<()> {
    /* ... */
    Ok(())
}
```

Supported keys: `viewport = "WxH"`, `locale`, `color_scheme`, `timezone_id`,
`user_agent`, `reduced_motion`, `forced_colors`, `service_workers`,
`storage_state`, `base_url`, `device_scale_factor`, and the boolean flags
`is_mobile`, `has_touch`, `offline`, `java_script_enabled`, `bypass_csp`,
`accept_downloads`, `ignore_https_errors`. Anything else (geolocation,
permissions, headers, credentials) goes through the raw escape hatch
`use_options = r#"{...}"#` (validated at compile time; structured keys win
on conflict).

### Parameterized tests

`#[ferritest_each]` expands one function into a test per data row. Fixture
parameters come first, then one parameter per tuple element. Every
`#[ferritest]` argument (plus `#[ignore]` and `#[should_panic]`) is accepted
and applies to all rows.

```rust
#[ferritest_each(data = [
    "admin login" => ("admin", "admin@example.com"),
    "guest login" => ("guest", "guest@example.com"),
], tag = "auth", retries = 1)]
async fn login(page: &Page, role: &str, email: &str) -> ferridriver_test::Result<()> {
    page.goto(format!("/login?role={role}")).await?;
    page.fill("#email", email).await?;
    Ok(())
}
```

The name in front of a row labels its test (`login (admin login)`); without
one the row's values become the suffix. `names = [...]` beside `data` names
all rows in one list.

## Custom fixtures

`#[fixture]` registers a scoped, dependency-injected fixture. Parameters work
like test parameters (`&T`, `Arc<T>`, `#[from("name")]`, or `TestContext`),
and bodies can be infallible (`-> T` / `-> Fixture<T>`) or fallible
(`-> Result<T, E>` / `-> Result<Fixture<T>, E>`):

```rust
#[fixture(scope = "worker")]                    // "test" (default) | "worker" | "global"
async fn db() -> ferridriver_test::Result<DbHandle> {
    DbHandle::connect().await
}

#[fixture(scope = "test")]
async fn seeded_users(db: &DbHandle) -> ferridriver_test::Result<Vec<User>> {
    db.seed_users().await
}

#[fixture(scope = "test")]
fn default_tags() -> Vec<String> {
    vec!["smoke".into(), "rust".into()]
}

#[ferritest]
async fn lists_users(page: &Page, seeded_users: &[User]) -> ferridriver_test::Result<()> {
    page.goto("/users").await?;
    expect(page.locator("li")).to_have_count(seeded_users.len()).await?;
    Ok(())
}
```

Custom fixtures may depend on any built-in (`request`, `test_info`, `browser`,
`context`, `page`). `Page` is a handle: `page.clone()` is the same page, for a
spawned task or a struct that keeps it. Fixtures are validated at startup: a worker or global fixture
cannot depend on a test-scoped one, and a cycle, or two fixtures of one
name anywhere in the binary, aborts the run before any test starts.

- `scope = "global"` creates one instance shared across all workers for the
  entire run and tears it down in LIFO order after all workers finish.
- `#[fixture(auto)]` resolves the fixture for every test in scope without an
  explicit parameter (Playwright's `auto: true`). `timeout = "10s"` bounds
  setup.
- Defining a fixture named `base_url` returning `String` automatically sets the
  base URL for both built-in `page` and `request` fixtures in that scope.

Fixtures that need cleanup return `Fixture<T>` with `.on_teardown(...)` or
fallible `.on_teardown_result(...)`; teardowns run when the fixture's scope
ends, in reverse setup order (LIFO):

```rust
#[fixture(scope = "worker")]
async fn db() -> ferridriver_test::Result<Fixture<DbHandle>> {
    let db = DbHandle::connect().await?;
    Ok(Fixture::new(db).on_teardown(|db| async move { db.drop_schema().await; }))
}
```

## Suites, hooks, and steps

Modules are suites. `#[before_all]` / `#[after_all]` run once per suite per
worker; `#[before_each]` / `#[after_each]` wrap every test. Hook parameters
resolve fixtures the same way tests do. Hooks declared at the crate root or in
a parent module are inherited by nested child modules (outer-to-inner for
`before_*`, inner-to-outer for `after_*`).

```rust
#[ferritest_suite(mode = "serial")]   // serial: one worker, source order, stop on failure
mod payment_flow {
    use ferridriver_test::prelude::*;

    #[before_each]
    async fn login(page: &Page) -> ferridriver_test::Result<()> {
        page.goto("/login").await?;
        Ok(())
    }

    #[ferritest]
    async fn initiate(page: &Page) -> ferridriver_test::Result<()> {
        step("submit payment", async {
            page.get_by_role("button").name("Pay").click().await?;
            Ok(())
        })
        .await?;
        Ok(())
    }
}
```

`#[ferritest_suite]` takes the arguments of `#[ferritest]` as well, for every
test in the module and in the modules inside it. Tags, locks and conditions
add up; a `timeout`, `retries` or context override closer to the test wins:

```rust
#[ferritest_suite(viewport = "390x844", is_mobile, tag = "mobile", timeout = "60s")]
mod mobile_checkout { /* ... */ }
```

## Driving the browser

Every option-taking operation returns a deferred action: await it directly
for defaults, or chain option setters first. No `None` arguments, no option
structs at call sites:

```rust
page.goto("https://example.com").await?;
page.goto("/orders").wait_until(LoadState::NetworkIdle).timeout(Duration::from_secs(10)).await?;

page.click("#submit").await?;
page.locator(".row").click().button(MouseButton::Right).position((8, 8)).await?;
locator.fill("hello").timeout(2_000).await?;
page.wait_for_url("**/dashboard").timeout(5_000).await?;

let png = page.screenshot().full_page(true).format(ScreenshotFormat::Jpeg).await?;
let ctx = browser
    .new_context()
    .locale("de-DE")
    .viewport((1280, 720))
    .geolocation((52.52, 13.4))
    .permissions(["geolocation"])
    .extra_http_headers([("x-tenant", "acme")])
    .await?;
// Or explicitly: ViewportOption::Size { width: 1280, height: 720 }
```

Locator filters, HTTP requests, route mocks, function waits, and script tags
follow the same shape:

```rust
let rows = page.get_by_role("listitem");
rows.filter().has_text("Ship it").click().await?;
rows.filter().has(page.get_by_role("button").name("Delete")).first();

let res = request.post("/api/todos").json(json!({ "title": "milk" })).header("x-trace", "1").await?;
expect(&res).to_have_status(201)?;
let todos: Vec<Todo> = request.get("/api/todos").param("done", "false").await?.json()?;

page.route("**/api/health", |route| route.fulfill().json(&json!({ "ok": true }))).await?;
page.route("**/api/slow", |route| async move {
    tokio::time::sleep(Duration::from_secs(1)).await;
    route.abort().reason(AbortReason::TimedOut).await
})
.await?;

page.wait_for_function("() => window.appReady").polling(100).await?;
page.wait_for_function("n => document.querySelectorAll('li').length === n").arg(3).await?;
page.add_script_tag().content("window.seed = 1").await?;
context.clear_cookies().name("session").await?;
```

Enumerated options are real enums (`LoadState`, `WaitState`,
`ScreenshotFormat`, `Role`, `MouseButton`, ...). A name that is only known at
run time goes through `name.parse()?`, which refuses one the option does not
have; timeout/delay setters take untyped millisecond literals (`2_000`) or a
`Duration`. Bindings and code that already hold a
parsed option struct pass it wholesale with `.options(bag)` or
`.maybe_options(maybe_bag)`.

`evaluate` takes any `Serialize` value as the argument and gives any
`Deserialize` type back, on `Page`, `Frame`, `Locator`, `JSHandle`,
`ElementHandle` and `Worker`:

```rust
let count: u32 = page.evaluate("() => document.images.length").await?;
let ok: bool = page.evaluate("sel => !!document.querySelector(sel)").arg("#app").await?;
let text: String = locator.evaluate("el => el.textContent").await?;
let prices: Vec<f64> = page.locator("tr").evaluate_all("(els, key) => els.map(el => +el.dataset[key])").arg("price").await?;
page.evaluate::<()>("() => window.scrollTo(0, 0)").await?;
```

`()` is the type of a script that returns nothing. A result that does not fit
the type is `FerriError::UnexpectedResult`, which shows both.

What has no JSON form stays in the page behind a handle, which goes back in as
an argument, alone or inside one:

```rust
let list = page.evaluate_handle("() => window.list").await?;
let nth: Option<String> = page.evaluate("([list, n]) => list[n]").arg((&list, 2)).await?;
```

Event waits arm before the triggering action runs, so nothing races:

```rust
let (download, ()) = page.expect_download(|| page.click("#export")).await?;
let (msg, ()) = page
    .expect_console(|| page.click("button"))
    .matching(|message| message.text().contains("saved"))
    .timeout(5_000)
    .await?;
let (tab, ()) = context.expect_page(|| page.click("a[target=_blank]")).await?;
```

(`expect_popup`, `expect_dialog`, `expect_request`, `expect_response`,
`expect_websocket`, `expect_worker`, `expect_file_chooser`, `expect_page_error`,
and the generic `expect_event(event, action)` follow the same shape. A context
has those of its own events, and a browser `expect_context`.) A dialog that is
expected or waited for stays open until you accept or dismiss it.

Listeners name the event by type and are handed what it carries. The same types
name what to wait for; a name as text works too, and gives the whole `PageEvent`:

```rust
page.on(event::Console, |message| println!("{}", message.text()));
page.on(event::Dialog, |dialog| async move { dialog.accept().await });

let saved = page
    .wait_for_event(event::Response)
    .matching(|response| response.status() == 201)
    .timeout(5_000);
page.click("#save").await?;
let saved = saved.await?;
```

A context, a browser, a worker and a `WebSocket` have the same methods. A wait
lasts as long as the default timeout of the page, and one on a worker or a
socket fails when that closes first:

```rust
let worker = page.wait_for_event(event::Worker).await?;
worker.on(event::Console, |message| println!("{}", message.text()));
let ready = worker.wait_for_event(event::Console).timeout(5_000).await?;
```

A function the page calls takes its arguments as a tuple and answers anything
serde can write:

```rust
page.expose_function("add", |(a, b): (f64, f64)| async move { Ok::<_, FerriError>(a + b) })
    .await?;
```

Everything registered this way (routes, exposed functions, init scripts, overlay
handlers, a HAR to answer from) hands back a `Disposable`, whose `dispose().await?`
takes that registration back.

`expose_binding` is the same with the page and frame the call came from. A
`WebSocket` is answered in the test the same way, and an overlay that gets in
the way of an action is dealt with when it does:

```rust
page.route_web_socket("**/chat", |socket| async move {
    let answers = socket.clone();
    socket.on_message(move |message| {
        let answers = answers.clone();
        async move { answers.send(message).await }
    });
})
.await?;

page.add_locator_handler(page.get_by_text("Subscribe?"), |overlay| async move {
    overlay.get_by_role("button").name("No thanks").click().await
})
.times(1)
.await?;
```

## Assertions

`expect()` gives auto-retrying, Playwright-scheduled assertions. Subjects are
accepted owned or borrowed — `expect(page)`, `expect(&page)`,
`expect(page.locator("h1"))`, `expect(&locator)`, `expect(&resp)`:

```rust
expect(page).to_have_title("Dashboard").await?;
expect(page.locator("h1")).to_have_text("Welcome").await?;
expect(&locator).not().to_be_visible().await?;
expect(&locator).timeout(10_000).to_have_count(3).await?;

// A matcher's options chain after it, up to the `.await`:
expect(&locator).to_have_text("hi").ignore_case(true).timeout(5_000).await?;
expect(page.get_by_role("checkbox")).to_be_checked().checked(false).await?;
// A list expects one entry per element, and a JS property takes any `Serialize`:
expect(page.get_by_role("listitem")).to_have_text(["alice", "bob"]).await?;
expect(page.locator("#editor")).to_have_js_property("selection", &[2, 5]).await?;

// Synchronous HTTP API response assertions:
let res = request.get("/api/todos").await?;
expect(&res).to_be_ok()?;
expect(&res).to_have_status(200)?;
expect(&res).to_have_header("content-type", regex::Regex::new("application/json")?)?;
```

Wherever Playwright takes `string | RegExp`, pass a string or a
`regex::Regex`; locators and assertions share one `StringOrRegex`. The
pattern runs in the page's JavaScript engine, so it must also be a
valid ECMAScript pattern (a leading `(?i)` becomes the `i` flag).

```rust
expect(page).to_have_url(regex::Regex::new(r"/todos$")?).await?;
let rows = page.get_by_role("listitem");
expect(rows.filter().has_text(regex::Regex::new(r"(?i)^ship")?)).to_have_count(1).await?;
```

`expect_poll` is Playwright's `expect.poll`: the timeout defaults to the
configured `expectTimeout`, and `.not()`, `.with_timeout()`,
`.with_message()` and `.with_intervals()` chain before the matcher
(`to_equal`, `to_satisfy`, `to_be_greater_than`, ...):

```rust
let db = DbHandle::connect().await?;
expect_poll(|| async { db.pending_jobs().await }).to_equal(0).await?;
expect_poll(|| async { page.url() }).not().to_equal("about:blank".into()).await?;
```

Screenshot and ARIA snapshot matchers (`to_have_screenshot`,
`to_match_aria_snapshot`) are in the prelude and accept the same subjects
as every other matcher; `to_have_screenshot` chains its options too
(`.full_page(true)`, `.max_diff_pixels(20)`, `.mask([".clock"])`). `to_pass` and the
value matchers (`expect_value`) live in `ferridriver_test::expect` (and
prelude).

Plain `assert!` / `assert_eq!` / `panic!` are safe inside tests, fixtures,
and hooks: the worker catches the unwind and records it as that test's
failure (with screenshot-on-failure), like any other assertion error.

## Errors

`?` works on any `std::error::Error` inside a test, hook, fixture or a
helper returning `ferridriver_test::Result<T>`, the way any throw fails
a Playwright test. Browser errors keep their Playwright class name
(`TimeoutError: ...`), assertion failures their diff, and other errors
their `source()` chain. The report names the line of the `?` (or of the
`.context(...)`) that raised it. `Context` (in the prelude) explains a failure or
a missing value; `TestFailure::msg` builds one from text:

```rust
#[ferritest]
async fn cart_is_not_empty(page: &Page) -> ferridriver_test::Result<()> {
    let total: u32 = page.locator("#total").inner_text().await?.parse().context("cart total")?;
    let names = page.locator("tr").all_inner_texts().await?;
    let first = names.first().context("no rows rendered")?;
    if total == 0 {
        return Err(TestFailure::msg(format!("empty cart beside {first}")));
    }
    Ok(())
}
```

## Testing a Rust web app

A server written in Rust can run directly inside the test process via
`AppServer::spawn_tcp` (Axum, Hyper, Loco, Warp, Poem) or
`AppServer::spawn_std_tcp` (Actix-web). Start it once globally in
`main!(|harness| ...)` or per-test inside a `#[fixture]`. `harness.serve`
starts it only when there are tests to run (not for `--list`), makes its URL
the run's base URL, and stops it afterwards; a server that exits while tests
run is reported as an error of the run. `bdd_main!(|harness| ...)` takes the
same harness:

```rust
// Shared global server with Harness:
ferridriver_test::main!(|harness| {
    let state = my_app::AppState::in_memory();
    let app = my_app::router(state.clone());
    harness
        .serve(|| AppServer::spawn_tcp(|listener, shutdown| async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(shutdown)
                .await
        }))
        .fixture("state", state)
        .run()
});
```

Or per-test isolated server + `base_url` fixture override:

```rust
#[fixture(scope = "test")]
async fn app() -> ferridriver_test::Result<Fixture<AppServer>> {
    let server = AppServer::spawn_tcp(|listener, shutdown| async move {
        axum::serve(listener, my_app::router(my_app::AppState::default()))
            .with_graceful_shutdown(shutdown)
            .await
    })
    .await?;
    Ok(Fixture::new(server).on_teardown(|s| async move { s.shutdown().await; }))
}

#[fixture(scope = "test")]
fn base_url(app: &AppServer) -> String {
    app.base_url().to_owned()
}
```

A client-side WebAssembly app (Leptos CSR, Dioxus web, Yew) is built
for `wasm32-unknown-unknown`, which the test harness cannot be. Keep
the harness in the same crate by making its dependencies host-only:

```toml
[target.'cfg(not(target_arch = "wasm32"))'.dev-dependencies]
ferridriver-test = "0.9"
tokio = { version = "1", features = ["rt-multi-thread"] }
```

Build the app first (`trunk build`, `dx build --platform web`) and let
the runner serve the output, so `page.goto("/todos")` and `request`
resolve against it:

```toml
[[test.webServer]]
staticDir = "dist"   # trunk; dx: "target/dx/<app>/debug/web/public"
spa = true           # client-side routes fall back to index.html
```

Prefer this to `command = "trunk serve"` or `dx serve`: a dev server
answers its readiness URL while it is still compiling, so the first
tests reach a build-progress page instead of the app.

See `site/docs/test-runner/frameworks.md` for complete guides for Axum,
Actix-web, Loco.rs, Ferro/Kit/Cot, Leptos, Dioxus, HTMX + Askama/Maud, and
Node-free GitHub Actions CI.

## Configuration

`ferridriver.toml`'s `[test]` section supplies defaults (workers, retries,
timeout, `expectTimeout` for the default `expect()` deadline, backend,
baseURL, reporters, viewport, storageState, webServer, projects, ...).
CLI flags after `--` override the file; `FERRITEST_*` environment
variables sit between the two. See `docs/` config reference for the full
key list.

## UI mode

`ferridriver rust-test --ui` serves the same localhost test workbench as
`ferridriver test --ui` and `ferridriver bdd --ui`: a live test tree with
filtering and sorting, `Inspector` (`Trace`, `Steps` waterfall, `Errors` with
unified diff, ARIA `errorContext`, and `Copy AI Prompt`, `Snapshots` with
Side-by-side / Slider / Diff / Onion skin and a 1:1 pixel zoom + loupe
lightbox, `Attachments`, `Output`), `Speedboard`, `Timeline`, Dark/Light
themes, and the embedded trace viewer (traces are forced on, so every finished
test gets one).

```sh
ferridriver rust-test --ui -p my-e2e-package --test e2e --headless
```

Because `#[ferritest]` tests live in separate harness binaries that must
be recompiled when sources change, the app does not run tests
in-process. Each cycle respawns cargo; harness binaries connect
back to the CLI over a unix socket, announce their discovered tests, and
stream reporter events while they run. On startup (and whenever a
watched `.rs` file changes) a list-only cycle (`cargo test --tests --
--list`) refreshes the sidebar without running anything. Runs happen on
explicit commands from the app: the cycle builds only the harness
binaries holding selected tests (`cargo test --test <bin>` per binary —
unrelated workspace tests and doctests never run), and the selection
travels as `FERRITEST_GREP` (patterns, single tests) or
`FERRITEST_ID_FILE` (exact id lists for run-file / run-failed, which
can exceed the env size limit). Stop kills the whole cycle (cargo,
harnesses, and their browsers).

Notes:

- Cycles always use `cargo test`, never nextest: a cycle follows one
  connection per harness binary, and nextest starts one process per test
  (`--runner nextest` is rejected with `--ui`).
- `--grep` and positional filters conflict with `--ui`; filter in-app.
- Compile errors show in the terminal that launched `--ui`, not in the
  app; the sidebar keeps its last good state until a cycle compiles.
