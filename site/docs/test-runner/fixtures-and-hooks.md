---
title: Fixtures and hooks
description: Scoped dependency-injected fixtures (Global, Worker, Test) with automatic LIFO teardown and inheritable lifecycle hooks in Rust tests.
---

# Fixtures and hooks

Dependency-injected fixtures with three scopes (`Global`, `Worker`, `Test`) and automatic LIFO teardown. Hooks attach to the suite or test lifecycle and inherit across nested modules.

:::tip Writing TypeScript specs?
This page covers Rust's `#[fixture]` and hook macros. For Playwright-style `test.extend<Fixtures>`, `{ option: true }`, and `mergeTests` in TypeScript, see [TypeScript & JS specs](/test-runner/typescript).
:::

## Built-in fixtures

| Name | Scope | Parameter type | Notes |
|---|---|---|---|
| `browser` | Worker | `&Browser` or `Arc<Browser>` | Reused across tests on the same worker |
| `context` | Test | `&BrowserContext` or `Arc<BrowserContext>` | Fresh browser context per test |
| `page` | Test | `&Page` | Fresh page per test (resolves `baseURL`) |
| `request` | Test | `&HttpClient` or `Arc<HttpClient>` | Fresh HTTP client per test (resolves `baseURL`) |
| `test_info` | Test | `&TestInfo` or `Arc<TestInfo>` | Retry index, output dir, attachments, steps |

## Scope hierarchy

```mermaid
flowchart TB
  G["Global pool<br/>shared once across all workers"] --> W["Worker pool<br/>one per worker"]
  W --> T["Test pool<br/>one per test"]

  class G fdAmber
  class W fdCopper
  class T fdEmerald
```

- **`Global` (`FixtureScope::Global`)**: Instantiated at most once per test run and shared across every worker of every project (guarded by per-fixture setup locks so concurrent workers never initialize it twice). Torn down in LIFO order after all workers finish; one that takes longer than the test timeout is given up on and fails the run. Values can also be seeded before the run via `Harness::fixture("name", value)` or `Harness::fixture_arc("name", arc)`.
- **`Worker` (`FixtureScope::Worker`)**: One instance per parallel worker, reused across all tests dispatched to that worker, and torn down in LIFO order on worker shutdown.
- **`Test` (`FixtureScope::Test`, default)**: Fresh instance per test, torn down in LIFO order right after the test body and `#[after_each]` hooks finish.

`pool.get::<T>("name")` walks the scope chain, resolves dependencies recursively, caches values, and registers teardowns. The fixture DAG and scope rules (for example, a worker fixture cannot depend on a test-scoped fixture, and a name belongs to one fixture in the whole binary) are validated at startup before any test executes.

## Injecting fixtures (`&T`, `Arc<T>`, `#[from("...")]`)

Tests, hooks, and custom fixtures declare dependencies directly in their parameter list:

- **`&T`** (idiomatic default): borrows the resolved fixture value directly (`page: &Page`, `request: &HttpClient`, `db: &SqlitePool`). `&[T]` borrows from a fixture returning `Vec<T>`, `&str` from one returning `String`.
- **`Arc<T>`**: receives the shared `Arc<T>` handle (handy when cloning into a spawned task; `Page`, `BrowserContext` and `Browser` are handles, so there `page.clone()` does).
- **`#[from("fixture_name")]`**: binds a fixture under a different local parameter name, or resolves a wildcard parameter.
- **`ctx: TestContext`**: dynamic/lazy access (`ctx.page().await?`, `ctx.request().await?`, `ctx.get::<T>("name").await?`).

```rust title="tests/orders.rs"
#[ferritest]
async fn creates_order(
    page: &Page,
    request: &HttpClient,
    #[from("seeded_users")] users: &[String],
) -> ferridriver_test::Result<()> {
    let resp = request.get("/api/users").await?;
    expect(&resp).to_have_status(200)?;
    page.goto(format!("/users/{}", users[0])).await?;
    expect(page.locator("h1")).to_have_text(&users[0]).await?;
    Ok(())
}
```

## Custom fixtures

Use `#[fixture]` to register a custom fixture. The function may be `fn` or `async fn`, take zero parameters or depend on other fixtures, and be **infallible** (`-> T` or `-> Fixture<T>`) or **fallible** (`-> Result<T, E>` or `-> Result<Fixture<T>, E>`):

```rust title="tests/fixtures.rs"
use ferridriver_test::prelude::*;

struct AdminUser {
    name: String,
    email: String,
}

/// Infallible test-scoped fixture — no `Result` wrapper needed.
#[fixture]
fn admin_user() -> AdminUser {
    AdminUser {
        name: "admin".into(),
        email: "admin@example.com".into(),
    }
}

/// Global fixture shared once across all workers with async LIFO teardown.
#[fixture(scope = "global")]
async fn api_server() -> ferridriver_test::Result<Fixture<AppServer>> {
    let server = AppServer::spawn_tcp(|listener, shutdown| async move {
        axum::serve(listener, my_app::router(my_app::AppState::default()))
            .with_graceful_shutdown(shutdown)
            .await
    })
    .await?;

    Ok(Fixture::new(server).on_teardown(|server| async move {
        server.shutdown().await;
    }))
}
```

### Teardown: `on_teardown` and `on_teardown_result`

Wrap any fixture value in `Fixture::new(value)` to attach cleanup that runs automatically in **reverse setup order (LIFO)** when the fixture's scope ends:

- **`.on_teardown(|val: Arc<T>| async move { ... })`** — infallible async cleanup.
- **`.on_teardown_result(|val: Arc<T>| async move { ... })`** — fallible async cleanup returning `Result<(), E>`. If a teardown returns `Err`, the test (for test-scoped fixtures) or the run (for worker/global fixtures) fails with that error while deeper fixtures still complete their LIFO teardown.

```rust title="tests/workspace_fixture.rs"
#[fixture(scope = "test")]
async fn temp_workspace() -> ferridriver_test::Result<Fixture<std::path::PathBuf>> {
    let dir = std::env::temp_dir().join(format!("e2e-{}", std::process::id()));
    tokio::fs::create_dir_all(&dir).await?;
    Ok(Fixture::new(dir).on_teardown_result(|dir| async move {
        tokio::fs::remove_dir_all(dir.as_ref()).await
    }))
}
```

### Overriding `base_url` with a fixture

Both built-in `page` and `request` fixtures automatically check for a user-defined fixture named `base_url` returning `String`. This makes per-test or global in-process servers plug straight into relative URLs like `page.goto("/todos")` and `request.get("/api/todos")`:

```rust title="tests/base_url_fixture.rs"
#[fixture(scope = "global")]
fn base_url(api_server: &AppServer) -> String {
    api_server.base_url().to_owned()
}
```

You can also define `base_url` at `scope = "test"` depending on a per-test server fixture so every parallel test gets its own isolated origin.

### Fixture attributes

- `scope = "test"` (default) | `"worker"` | `"global"`
- `auto` — resolve this fixture automatically for every test in scope even when not listed in the test's parameters (Playwright's `auto: true`).
- `timeout = "10s"` — override setup timeout for this fixture.

## Hooks

All hook macros (`#[before_all]`, `#[after_all]`, `#[before_each]`, `#[after_each]`) take no attributes. Hook parameters resolve fixtures the same way tests do (`&T`, `Arc<T>`, `#[from("...")]`, or `TestContext`), and hooks support both implicit `?` and explicit `IntoTestResult` return types.

- Suite hooks (`#[before_all]` / `#[after_all]`) run once per suite per worker: before its first test, and before the worker goes on to a test outside the suite. Each has the test timeout to itself.
- A test that timed out still has its `after_each` hooks run, and one that hangs there still has its fixtures torn down.
- A worker whose test timed out is replaced, so the tests after it start with fresh worker fixtures and suite hooks.
- Test hooks (`#[before_each]` / `#[after_each]`) run around every test.
- **Parent-module inheritance**: hooks declared at the crate root apply to every suite in the binary, and hooks declared in a parent module apply to all nested child modules. `before_*` hooks execute **outermost-to-innermost** (in source order within each module); `after_*` hooks execute **innermost-to-outermost**.

```rust title="tests/billing.rs"
use ferridriver_test::prelude::*;

#[before_each]
async fn set_auth(context: &BrowserContext) -> ferridriver_test::Result<()> {
    context.add_cookies(vec![/* ... */]).await?;
    Ok(())
}

mod billing {
    use ferridriver_test::prelude::*;

    // Runs after the crate-root `set_auth` hook.
    #[before_each]
    async fn open_billing(page: &Page) -> ferridriver_test::Result<()> {
        page.goto("/billing").await?;
        Ok(())
    }

    // Runs before any parent `#[after_each]` hooks, even if the test fails.
    #[after_each]
    async fn capture_url(page: &Page, test_info: &TestInfo) {
        test_info.attach("final_url", "text/plain", page.url()).await;
    }

    #[ferritest]
    async fn shows_invoices(page: &Page) -> ferridriver_test::Result<()> {
        expect(page.get_by_role("heading")).to_have_text("Invoices").await?;
        Ok(())
    }
}
```

## Per-test lifecycle

```mermaid
sequenceDiagram
  autonumber
  participant G as Global pool
  participant W as Worker
  participant S as Suite hooks
  participant T as Test body
  participant F as Fixtures

  G->>W: inherit Global fixtures
  S->>W: beforeAll (outer -> inner, once per worker per suite)
  loop each test of the suite
    W->>F: resolve auto + requested Test fixtures (incl. base_url, context, page, request)
    W->>T: beforeEach (outer -> inner)
    W->>T: run body (timeout; 3x for slow)
    W->>T: afterEach (inner -> outer, runs even on failure)
    alt test failed
      W->>W: screenshot / trace / video
    end
    W->>F: close context + teardown Test fixtures (LIFO)
  end
  W->>S: afterAll (inner -> outer, before a test outside the suite)
  W->>G: teardown Worker fixtures (LIFO)
  G->>G: teardown Global fixtures (LIFO)
```

## Hooks vs fixtures

Both run around tests, but they solve different problems:

- **Fixtures** are *pull*-based. The test asks for what it needs; unused fixtures never run (unless marked `auto`). They carry typed values and automatic LIFO teardown.
- **Hooks** are *push*-based. They run for every test in the module (and its submodules) whether the test references them or not. They carry side effects.

If you have a value to inject or a resource with setup and cleanup, make it a fixture. If you have a side effect that every test in a module needs (such as opening a shared starting route or capturing diagnostics on failure), make it a hook.

## Practical guidance

- **Prefer test-scope over worker-scope.** If a fixture is cheap (tens of ms), recreate it per test so parallel tests never pollute one another.
- **Use `Global` scope for one-per-run infrastructure.** An in-process `AppServer`, a migrated shared database container, or an auth token minted once per run belongs in `#[fixture(scope = "global")]` or `Harness::fixture`.
- **Use `Worker` scope for expensive per-worker state** — like a browser instance or a per-worker database schema.
- **Don't wrap `page` in a redundant alias fixture.** `page` is already a test-scoped built-in; pass `page: &Page` directly.
- **Inspect teardown state live with `--debug=fail`.** When a test fails before teardown, `ferridriver rust-test --debug=fail` holds the browser open as a [named session](/scripting/named-sessions) before test fixtures tear down. Using `--debug` or `--debug=fail` in a Rust harness binary requires adding `ferridriver-script` to `[dev-dependencies]` and linking it with `use ferridriver_script as _;`.
